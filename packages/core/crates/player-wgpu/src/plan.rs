//! A plan the renderer can draw: its player core, with the programs its passes
//! run and the media files its assets read.

use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};

use player_core::player::{MediaInfo, Player};

use crate::error::Error;
use crate::media::{decode_image, media_error};
use crate::renderer::Renderer;
use crate::shader::PassShader;
use crate::slots::SlotBuffer;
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

/// A program's GPU state: its shader, the blocks its draws bind, and its bind groups.
pub(crate) struct ProgramSlot {
    pub shader: PassShader,
    pub key: u64,
    pub frame: SlotBuffer,
    pub values: SlotBuffer,
    pub uniforms: wgpu::Buffer,
    /// Keyed by the uids of the textures the draw reads; cleared when a slot buffer is made again.
    pub bind_groups: HashMap<Vec<u64>, wgpu::BindGroup>,
}

/// A plan compiled for a renderer: it draws a frame with `Renderer::draw` each time.
pub struct CompiledPlan {
    pub(crate) player: Player,
    pub(crate) programs: Vec<ProgramSlot>,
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

    /// Runs every pass on every frame, rather than only those whose results have changed and
    /// are read: for timing passes.
    pub fn set_draw_all(&mut self, draw_all: bool) {
        self.player.set_draw_all(draw_all);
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
                    frame: SlotBuffer::new(shader.frame.size, alignment),
                    values: SlotBuffer::new(shader.frame_values.size, alignment),
                    key: hasher.finish(),
                    uniforms,
                    bind_groups: HashMap::new(),
                    shader,
                }
            })
            .collect();
        let mut player = input.player;
        player.set_limits(self.max_dimension());
        // The player sizes what reads an image from the size it's told, so every
        // image is decoded and reported up front; the assets with no file are videos.
        let names = player.asset_names().to_vec();
        let mut images = vec![None; names.len()];
        for (index, name) in names.iter().enumerate() {
            if input.videos.contains(name) {
                continue;
            }
            let Some(bytes) = input.media.get(name) else {
                continue;
            };
            let image = decode_image(bytes).map_err(|e| media_error(name, e))?;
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
            images,
            videos: input.videos,
            textures: Vec::new(),
            buffers: Vec::new(),
            borrowed: Vec::new(),
            presented: None,
        })
    }
}
