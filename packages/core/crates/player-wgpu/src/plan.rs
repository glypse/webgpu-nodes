//! A plan the renderer can draw: its player core, with the programs its passes
//! run and the media files its assets read.

use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};

use player_core::player::{MediaInfo, Player};

use crate::error::Error;
use crate::media::{decode_flipped, media_error};
use crate::renderer::Renderer;
use crate::shader::PassShader;
use crate::texture::{Buffer, Texture};

/// What a renderer compiles a plan from.
pub struct PlanInput {
    /// The player core, loaded with the plan and its frame program.
    pub player: Player,
    /// Each pass's program, by pass index: the order the core numbers the passes in.
    pub shaders: Vec<PassShader>,
    /// The bytes of each image asset's file, by the asset's id.
    pub media: HashMap<String, Vec<u8>>,
    /// The ids of the video assets, which the native renderer doesn't decode yet.
    pub videos: HashSet<String>,
}

/// A program's GPU state: its shader, its uniform block, and its bind groups.
pub(crate) struct ProgramSlot {
    pub shader: PassShader,
    pub key: u64,
    pub uniforms: wgpu::Buffer,
    /// Keyed by the uids of the textures the draw reads; cleared when the blocks are made again.
    pub bind_groups: HashMap<Vec<u64>, wgpu::BindGroup>,
}

/// Below this many bytes the blocks' buffer is never given back.
const SHRINK_ABOVE: u64 = 16 * 1024;
const SHRINK_RATIO: u64 = 4;

/// The frame's data region, which every draw of a plan binds at its offsets. It's written whole,
/// once a frame, before the frame's commands are encoded.
#[derive(Default)]
pub(crate) struct Blocks {
    /// The smallest the region is: the largest frame or frame value block, which a draw at offset
    /// zero binds whole even when the frame wrote no values.
    floor: u64,
    buffer: Option<wgpu::Buffer>,
    capacity: u64,
    /// The region's bytes padded with zeros, when they don't fill a whole number of words.
    staging: Vec<u8>,
}

impl Blocks {
    pub fn new(floor: u64) -> Self {
        Self {
            floor,
            ..Self::default()
        }
    }

    /// Writes `data` at the start of the region, making the buffer again when it's too small or
    /// much too large for it. Returns whether it was made again, which invalidates bind groups on it.
    pub fn write(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        data: &[u8],
    ) -> Result<bool, Error> {
        let needed = (data.len() as u64).max(self.floor).next_multiple_of(4);
        let shrink = self.capacity > SHRINK_ABOVE && needed * SHRINK_RATIO < self.capacity;
        let mut made = false;
        if self.buffer.is_none() || needed > self.capacity || shrink {
            let capacity = if shrink {
                needed * 2
            } else {
                needed.max(self.capacity * 2)
            };
            if capacity > device.limits().max_buffer_size {
                return Err(Error::Frame(
                    "a frame draws more passes than the device has room for".into(),
                ));
            }
            self.buffer = Some(device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("player blocks"),
                size: capacity,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
            self.capacity = capacity;
            made = true;
        }
        if let Some(buffer) = &self.buffer {
            if needed == data.len() as u64 {
                queue.write_buffer(buffer, 0, data);
            } else {
                // Padded to a word, or to the floor, with zeros the frame didn't write.
                self.staging.clear();
                self.staging.extend_from_slice(data);
                self.staging.resize(needed as usize, 0);
                queue.write_buffer(buffer, 0, &self.staging);
            }
        }
        Ok(made)
    }

    /// The buffer the region is in; `write` makes it.
    pub fn buffer(&self) -> Option<&wgpu::Buffer> {
        self.buffer.as_ref()
    }
}

/// A plan compiled for a renderer: it draws a frame with `Renderer::draw` each time.
pub struct CompiledPlan {
    pub(crate) player: Player,
    pub(crate) programs: Vec<ProgramSlot>,
    pub(crate) blocks: Blocks,
    pub(crate) videos: HashSet<String>,
    /// Decoded images, by asset index, made when the plan is compiled.
    pub(crate) images: Vec<Option<Texture>>,
    /// The textures the frame's commands made, by texture id.
    pub(crate) textures: Vec<Option<Texture>>,
    /// The buffers the frame's commands made, numbered together with the textures.
    pub(crate) buffers: Vec<Option<Buffer>>,
    /// Media textures, by texture id: they belong to the images, not the commands.
    pub(crate) borrowed: Vec<Option<Texture>>,
    /// The texture the last frame presented to, when it presented to one.
    pub(crate) presented: Option<u32>,
}

impl CompiledPlan {
    /// The texture of an id the frame's commands made or borrowed.
    pub fn texture(&self, id: u32) -> Option<&Texture> {
        self.borrowed
            .get(id as usize)
            .and_then(Option::as_ref)
            .or_else(|| self.textures.get(id as usize).and_then(Option::as_ref))
    }

    /// The texture the last frame was drawn into, once a frame has been drawn.
    pub fn target(&self) -> Option<u32> {
        self.player.target()
    }

    /// The texture the last frame presented into, when it presented to a texture.
    pub fn presented(&self) -> Option<u32> {
        self.presented
    }

    /// Changes the uniform values the next frame writes.
    pub fn update_uniforms(&mut self, changes: Vec<(String, Vec<f64>)>) {
        self.player.update_uniforms(changes);
    }

    /// The live values the plan reads, by name (`frame_ir::live` says what they are): what the caller
    /// has to measure for it. None when nothing it draws depends on the host.
    pub fn live_names(&self) -> &[String] {
        self.player.live_names()
    }

    /// Gives the live values the next frame reads, by name. One not named is its default, so a
    /// caller that knows nothing draws the defaults.
    pub fn set_live(&mut self, values: &[(String, f64)]) {
        let names = self.player.live_names();
        let ordered = names
            .iter()
            .map(|name| {
                values
                    .iter()
                    .find(|(given, _)| given == name)
                    .map_or(f64::NAN, |(_, value)| *value)
            })
            .collect();
        self.player.set_live(ordered);
    }

    /// The trackers the plan reads: what the caller's tracking has to run for it, numbered by their
    /// place in this list for `set_tracking`. Empty for a plan that reads no tracked point.
    pub fn trackers(&self) -> &[player_plan::Tracker] {
        self.player.trackers()
    }

    /// Gives one person's one set of a tracker (`frame_ir::tracking::Set::index`), `Set::stride`
    /// numbers for each of its points, for the next frames: its values and buffers.
    pub fn set_tracking(&mut self, tracker: u32, person: u32, set: u32, values: &[f32]) {
        self.player.set_tracking(tracker, person, set, values);
    }

    /// Runs every pass on every frame, rather than only those whose results have changed and
    /// are read: for timing passes.
    pub fn set_draw_all(&mut self, draw_all: bool) {
        self.player.set_draw_all(draw_all);
    }

    /// Draws the passes that only copy a loop's result, instead of handing its texture over: for
    /// tests that compare the two.
    pub fn set_alias(&mut self, alias: bool) {
        self.player.set_alias(alias);
    }

    /// The format the frame is drawn into, when a host asks for more precision than the default.
    pub fn set_target_format(&mut self, format: player_plan::Format) {
        self.player.set_target_format(format);
    }
}

impl Renderer {
    /// Compiles a plan: its programs' GPU state, and the player that records its frames.
    pub fn compile(&mut self, input: PlanInput) -> Result<CompiledPlan, Error> {
        let alignment = self.device().limits().min_uniform_buffer_offset_alignment;
        let floor = input
            .shaders
            .iter()
            .map(|s| u64::from(s.frame.size.max(s.frame_values.size)))
            .max()
            .unwrap_or(0);
        let programs = input
            .shaders
            .into_iter()
            .map(|shader| {
                let mut hasher = DefaultHasher::new();
                shader.hash(&mut hasher);
                let uniforms = self.device().create_buffer(&wgpu::BufferDescriptor {
                    label: Some("player uniforms"),
                    size: u64::from(shader.uniforms.size.max(16)),
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                ProgramSlot {
                    key: hasher.finish(),
                    uniforms,
                    bind_groups: HashMap::new(),
                    shader,
                }
            })
            .collect();
        let mut player = input.player;
        player.set_limits(self.max_dimension(), alignment);
        // The player sizes what reads an image from the size it's told, so every
        // image is decoded and reported up front; the assets with no file are videos.
        let names = player.asset_names().to_vec();
        let mut images = vec![None; names.len()];
        for (index, name) in names.iter().enumerate() {
            if input.videos.contains(name) {
                continue;
            }
            // A camera's picture is the image the caller gave for it, or for every camera under
            // `CAMERA_PREFIX`, flipped as the node says; without one the camera is transparent.
            let camera = frame_ir::live::camera_of(name);
            let given = input
                .media
                .get(name)
                .or_else(|| camera.and_then(|_| input.media.get(frame_ir::live::CAMERA_PREFIX)));
            let Some(bytes) = given else {
                continue;
            };
            let mirror = camera.is_some_and(|(_, mirror)| mirror);
            let image = decode_flipped(bytes, mirror).map_err(|e| media_error(name, e))?;
            player.set_media(
                index as u32,
                MediaInfo {
                    width: image.width,
                    height: image.height,
                    duration: 0.0,
                },
            );
            images[index] = Some(self.upload_image(&image));
        }
        Ok(CompiledPlan {
            player,
            programs,
            blocks: Blocks::new(floor),
            images,
            videos: input.videos,
            textures: Vec::new(),
            buffers: Vec::new(),
            borrowed: Vec::new(),
            presented: None,
        })
    }
}
