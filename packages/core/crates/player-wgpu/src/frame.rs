//! Draws a frame: the player records its command list, and the renderer carries
//! each command out on the GPU (see `player_core::commands` for the encoding).

use player_core::commands::{
    BIND_BUFFERS, COPY_BUFFER, CREATE_BUFFER, CREATE_TEXTURE, DISPATCH, DRAW, DRAW_SURFACE,
    FILL_BUFFER, FREE_TEXTURE, GENERATE_MIPS, MEDIA_VIDEO, PRESENT, REQUEST_MEDIA, TARGET_SURFACE,
    WRITE_ARRAY, WRITE_BUFFER, WRITE_UNIFORMS,
};
use player_core::player::{ColourSpace, FrameInputs, Present, colour_from_code, error_text};
use player_plan::Format;
use wgpu::util::DeviceExt;

use crate::error::Error;
use crate::media::media_error;
use crate::plan::{CompiledPlan, ProgramSlot};
use crate::renderer::Renderer;
use crate::shader::Entries;
use crate::texture::{Buffer, Texture, format_of};

/// One frame to draw.
pub struct FrameRequest<'a> {
    pub inputs: FrameInputs,
    /// The canvas the frame is drawn at, in pixels.
    pub canvas: (u32, u32),
    pub colour: ColourSpace,
    /// What the frame is presented to: a texture the player makes for reading back, or a surface.
    pub present: Option<Present>,
    /// Whether video frames are decoded before the draws that read them.
    pub exact_media: bool,
    /// The texture a present to surface `0` draws into; it needs `RENDER_ATTACHMENT` usage.
    pub surface: Option<&'a wgpu::Texture>,
}

/// A draw's or a dispatch's fields, as the core writes them. A dispatch's
/// `targets` are its storage textures, and its size is in workgroups.
struct DrawFields<'a> {
    program: u32,
    width: u32,
    height: u32,
    frame: usize,
    values: usize,
    targets: &'a [u32],
    textures: &'a [u32],
}

impl Renderer {
    /// Draws a frame of `plan`: records its commands, then carries them out and submits them.
    pub fn draw(
        &mut self,
        plan: &mut CompiledPlan,
        request: FrameRequest<'_>,
    ) -> Result<(), Error> {
        plan.player.set_canvas(request.canvas.0, request.canvas.1);
        plan.player
            .frame(
                request.inputs,
                request.colour,
                request.present,
                request.exact_media,
            )
            .map_err(|code| Error::Frame(error_text(code).to_owned()))?;
        let scope = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let result = self.record(plan, request.surface);
        let refused = pollster::block_on(scope.pop());
        if result.is_err() || refused.is_some() {
            plan.player.invalidate();
        }
        result?;
        match refused {
            Some(error) => Err(Error::Gpu(error.to_string())),
            None => Ok(()),
        }
    }

    fn record(
        &mut self,
        plan: &mut CompiledPlan,
        surface: Option<&wgpu::Texture>,
    ) -> Result<(), Error> {
        // A clone, so the lookups don't hold `self` while the caches are updated.
        let empty = self.empty.clone();
        let CompiledPlan {
            player,
            programs,
            blocks,
            images,
            videos,
            textures,
            buffers,
            borrowed,
            presented,
        } = plan;
        // The buffers of the next draw or dispatch.
        let mut bound: Vec<Buffer> = Vec::new();
        let words = player.commands();
        let data = player.data();
        let commands = split(words)?;
        *presented = None;

        // The region is written before the encoder is made, so the commands bind it whole.
        if blocks.write(&self.device, &self.queue, data)? {
            for slot in programs.iter_mut() {
                slot.bind_groups.clear();
            }
        }
        let block_buffer = blocks
            .buffer()
            .ok_or_else(|| Error::Frame("the frame's blocks aren't made".into()))?;

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("player frame"),
            });
        for &(op, fields) in &commands {
            match op {
                CREATE_TEXTURE => {
                    let [id, width, height, format, levels, _copy, storage] = fixed::<7>(fields)?;
                    let format = Format::ALL
                        .get(format as usize)
                        .copied()
                        .ok_or_else(|| Error::Frame(format!("unknown format {format}")))?;
                    let made = Texture::with_usage(
                        &self.device,
                        width,
                        height,
                        format_of(format),
                        levels,
                        storage == 1,
                    );
                    store(textures, id, Some(made));
                }
                // A buffer too: the two are numbered together.
                FREE_TEXTURE => {
                    let [id] = fixed::<1>(fields)?;
                    let texture = take(textures, id).map(|t| t.uid);
                    let freed = texture.or(take(buffers, id).map(|b| b.uid));
                    // A bind group keeps what it binds alive.
                    if let Some(uid) = freed {
                        for slot in programs.iter_mut() {
                            slot.bind_groups.retain(|uids, _| !uids.contains(&uid));
                        }
                    }
                }
                CREATE_BUFFER => {
                    let [id, size] = fixed::<2>(fields)?;
                    store(buffers, id, Some(Buffer::new(&self.device, size)));
                }
                FILL_BUFFER => {
                    let [id, value] = fixed::<2>(fields)?;
                    match textures.get(id as usize).and_then(Option::as_ref) {
                        Some(texture) => {
                            encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                                label: Some("player clear"),
                                color_attachments: &[Some(clear_attachment(&texture.first_level))],
                                depth_stencil_attachment: None,
                                timestamp_writes: None,
                                occlusion_query_set: None,
                                multiview_mask: None,
                            });
                        }
                        None => self.fill(&mut encoder, buffer(buffers, id)?, value),
                    }
                }
                WRITE_BUFFER => {
                    let [id, offset, length] = fixed::<3>(fields)?;
                    let bytes = bytes_at(data, offset as usize, length as usize);
                    self.queue
                        .write_buffer(&buffer(buffers, id)?.buffer, 0, bytes);
                }
                COPY_BUFFER => {
                    let [source, target, size] = fixed::<3>(fields)?;
                    encoder.copy_buffer_to_buffer(
                        &buffer(buffers, source)?.buffer,
                        0,
                        &buffer(buffers, target)?.buffer,
                        0,
                        u64::from(size),
                    );
                }
                BIND_BUFFERS => {
                    let ids = fields
                        .split_first()
                        .and_then(|(&count, ids)| ids.get(..count as usize))
                        .ok_or_else(|| Error::Frame("a command has too few fields".into()))?;
                    bound = ids
                        .iter()
                        .map(|&id| buffer(buffers, id).cloned())
                        .collect::<Result<Vec<_>, _>>()?;
                }
                WRITE_ARRAY => {
                    let [id, width, offset, length] = fixed::<4>(fields)?;
                    let bytes = bytes_at(data, offset as usize, length as usize);
                    let index = id as usize;
                    if textures.get(index).is_none_or(Option::is_none) {
                        let made =
                            Texture::new(&self.device, width, 1, format_of(Format::R32Float), 1);
                        store(textures, id, Some(made));
                    }
                    let texture = textures[index]
                        .as_ref()
                        .ok_or_else(|| Error::Frame("an array's texture isn't made".into()))?;
                    self.queue.write_texture(
                        wgpu::TexelCopyTextureInfo {
                            texture: &texture.texture,
                            mip_level: 0,
                            origin: wgpu::Origin3d::ZERO,
                            aspect: wgpu::TextureAspect::All,
                        },
                        bytes,
                        wgpu::TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(length),
                            rows_per_image: Some(1),
                        },
                        wgpu::Extent3d {
                            width,
                            height: 1,
                            depth_or_array_layers: 1,
                        },
                    );
                }
                WRITE_UNIFORMS => {
                    let [program, offset, length] = fixed::<3>(fields)?;
                    let slot = program_slot(programs, program)?;
                    let bytes = bytes_at(data, offset as usize, length as usize);
                    self.queue.write_buffer(&slot.uniforms, 0, bytes);
                }
                DRAW => {
                    let bound = std::mem::take(&mut bound);
                    let draw = draw_fields(fields)?;
                    let (frame_offset, values_offset) = (draw.frame as u32, draw.values as u32);
                    let targets = draw
                        .targets
                        .iter()
                        .map(|&id| lookup(&empty, textures, borrowed, id))
                        .collect::<Result<Vec<_>, _>>()?;
                    let formats: Vec<wgpu::TextureFormat> =
                        targets.iter().map(|t| t.format).collect();
                    let slot = program_slot(programs, draw.program)?;
                    let pipeline = self.pipeline(slot.key, &slot.shader, &formats)?;
                    let read = draw
                        .textures
                        .iter()
                        .map(|&id| lookup(&empty, textures, borrowed, id))
                        .collect::<Result<Vec<_>, _>>()?;
                    let uids: Vec<u64> = (0..slot.shader.textures.len())
                        .map(|i| read.get(i).copied().unwrap_or(&empty).uid)
                        .chain(bound.iter().map(|b| b.uid))
                        .collect();
                    let bind_group = match slot.bind_groups.get(&uids) {
                        Some(group) => group.clone(),
                        None => {
                            let group = self.bind_group(
                                &empty,
                                slot,
                                block_buffer,
                                &pipeline.layout,
                                &[],
                                &read,
                                &bound,
                            )?;
                            slot.bind_groups.insert(uids, group.clone());
                            group
                        }
                    };
                    let attachments: Vec<Option<wgpu::RenderPassColorAttachment>> = targets
                        .iter()
                        .map(|t| Some(clear_attachment(&t.first_level)))
                        .collect();
                    // Dynamic offsets follow the bindings' order.
                    let offsets = if slot.shader.frame.binding < slot.shader.frame_values.binding {
                        [frame_offset, values_offset]
                    } else {
                        [values_offset, frame_offset]
                    };
                    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("player draw"),
                        color_attachments: &attachments,
                        depth_stencil_attachment: None,
                        timestamp_writes: None,
                        occlusion_query_set: None,
                        multiview_mask: None,
                    });
                    pass.set_pipeline(&pipeline.pipeline);
                    pass.set_bind_group(0, &bind_group, &offsets);
                    pass.draw(0..3, 0..1);
                }
                DISPATCH => {
                    let bound = std::mem::take(&mut bound);
                    let draw = draw_fields(fields)?;
                    let (frame_offset, values_offset) = (draw.frame as u32, draw.values as u32);
                    let storage = draw
                        .targets
                        .iter()
                        .map(|&id| lookup(&empty, textures, borrowed, id))
                        .collect::<Result<Vec<_>, _>>()?;
                    let slot = program_slot(programs, draw.program)?;
                    let pipeline = self.compute_pipeline(slot.key, &slot.shader)?;
                    let read = draw
                        .textures
                        .iter()
                        .map(|&id| lookup(&empty, textures, borrowed, id))
                        .collect::<Result<Vec<_>, _>>()?;
                    let uids: Vec<u64> = storage
                        .iter()
                        .chain(read.iter())
                        .map(|t| t.uid)
                        .chain(bound.iter().map(|b| b.uid))
                        .collect();
                    let bind_group = match slot.bind_groups.get(&uids) {
                        Some(group) => group.clone(),
                        None => {
                            let group = self.bind_group(
                                &empty,
                                slot,
                                block_buffer,
                                &pipeline.layout,
                                &storage,
                                &read,
                                &bound,
                            )?;
                            slot.bind_groups.insert(uids, group.clone());
                            group
                        }
                    };
                    let offsets = if slot.shader.frame.binding < slot.shader.frame_values.binding {
                        [frame_offset, values_offset]
                    } else {
                        [values_offset, frame_offset]
                    };
                    let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                        label: Some("player dispatch"),
                        timestamp_writes: None,
                    });
                    pass.set_pipeline(&pipeline.pipeline);
                    pass.set_bind_group(0, &bind_group, &offsets);
                    pass.dispatch_workgroups(draw.width, draw.height, 1);
                }
                GENERATE_MIPS => {
                    let [id] = fixed::<1>(fields)?;
                    let texture = lookup(&empty, textures, borrowed, id)?.clone();
                    let pipeline = self.mips_pipeline(texture.format);
                    let groups = texture.mip_groups.get_or_init(|| {
                        (1..texture.levels as usize)
                            .map(|level| {
                                self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                                    label: Some("player mips"),
                                    layout: &pipeline.layout,
                                    entries: &[wgpu::BindGroupEntry {
                                        binding: 0,
                                        resource: wgpu::BindingResource::TextureView(
                                            &texture.level_views[level - 1],
                                        ),
                                    }],
                                })
                            })
                            .collect()
                    });
                    for level in 1..texture.levels as usize {
                        let target = &texture.level_views[level];
                        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                            label: Some("player mips"),
                            color_attachments: &[Some(clear_attachment(target))],
                            depth_stencil_attachment: None,
                            timestamp_writes: None,
                            occlusion_query_set: None,
                            multiview_mask: None,
                        });
                        pass.set_pipeline(&pipeline.pipeline);
                        pass.set_bind_group(0, &groups[level - 1], &[]);
                        pass.draw(0..3, 0..1);
                    }
                }
                PRESENT => {
                    let [source, target, kind, colour, premultiply] = fixed::<5>(fields)?;
                    let source = lookup(&empty, textures, borrowed, source)?.clone();
                    let colour = colour_from_code(colour);
                    let premultiply = premultiply == 1;
                    let (format, view, to_texture) = if kind == TARGET_SURFACE {
                        let surface = surface.ok_or_else(|| {
                            Error::Frame(
                                "the frame presents to a surface, and none was given".into(),
                            )
                        })?;
                        (
                            surface.format(),
                            surface.create_view(&Default::default()),
                            None,
                        )
                    } else {
                        let texture = lookup(&empty, textures, borrowed, target)?;
                        (texture.format, texture.first_level.clone(), Some(target))
                    };
                    let pipeline = self.present_pipeline(format, colour, premultiply);
                    let group = source.present_group.get_or_init(|| {
                        self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                            label: Some("player present"),
                            layout: &pipeline.layout,
                            entries: &[wgpu::BindGroupEntry {
                                binding: 0,
                                resource: wgpu::BindingResource::TextureView(&source.view),
                            }],
                        })
                    });
                    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("player present"),
                        color_attachments: &[Some(clear_attachment(&view))],
                        depth_stencil_attachment: None,
                        timestamp_writes: None,
                        occlusion_query_set: None,
                        multiview_mask: None,
                    });
                    pass.set_pipeline(&pipeline.pipeline);
                    pass.set_bind_group(0, group, &[]);
                    pass.draw(0..3, 0..1);
                    drop(pass);
                    if let Some(id) = to_texture {
                        *presented = Some(id);
                    }
                }
                REQUEST_MEDIA => {
                    let [id, asset, flags, _time] = fixed::<4>(fields)?;
                    let name = player
                        .asset_names()
                        .get(asset as usize)
                        .cloned()
                        .ok_or_else(|| Error::Plan(format!("unknown asset {asset}")))?;
                    // A camera's picture comes from the caller; without one it is transparent.
                    if frame_ir::live::camera_of(&name).is_some() {
                        let picture = images
                            .get(asset as usize)
                            .and_then(Option::as_ref)
                            .unwrap_or(&empty);
                        store(borrowed, id, Some(picture.clone()));
                        continue;
                    }
                    if flags & MEDIA_VIDEO != 0 || videos.contains(&name) {
                        return Err(Error::VideoUnsupported(name));
                    }
                    let image = images
                        .get(asset as usize)
                        .and_then(Option::as_ref)
                        .ok_or_else(|| media_error(&name, "no file was given for it"))?;
                    store(borrowed, id, Some(image.clone()));
                }
                DRAW_SURFACE => {
                    return Err(Error::Frame(
                        "a direct frame's surface draw isn't supported by this backend".into(),
                    ));
                }
                other => return Err(Error::Frame(format!("unknown command {other}"))),
            }
        }
        self.queue.submit(Some(encoder.finish()));
        Ok(())
    }

    /// Sets every word of `buffer` to `value`. A value other than zero is copied
    /// from a buffer holding it: a queue write would land before the whole frame.
    fn fill(&mut self, encoder: &mut wgpu::CommandEncoder, target: &Buffer, value: u32) {
        let size = target.buffer.size();
        if value == 0 {
            encoder.clear_buffer(&target.buffer, 0, None);
            return;
        }
        let source = match self.fills.get(&value) {
            Some(source) if source.size() >= size => source.clone(),
            _ => {
                let source = self
                    .device
                    .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                        label: Some("player fill"),
                        contents: &value.to_ne_bytes().repeat(size as usize / 4),
                        usage: wgpu::BufferUsages::COPY_SRC,
                    });
                self.fills.insert(value, source.clone());
                source
            }
        };
        encoder.copy_buffer_to_buffer(&source, 0, &target.buffer, 0, size);
    }

    #[allow(clippy::too_many_arguments)]
    fn bind_group(
        &mut self,
        empty: &Texture,
        slot: &ProgramSlot,
        blocks: &wgpu::Buffer,
        layout: &wgpu::BindGroupLayout,
        storage: &[&Texture],
        read: &[&Texture],
        buffers: &[Buffer],
    ) -> Result<wgpu::BindGroup, Error> {
        let shader = &slot.shader;
        let mut entries = vec![
            wgpu::BindGroupEntry {
                binding: shader.frame.binding,
                resource: block_binding(blocks, shader.frame.size),
            },
            wgpu::BindGroupEntry {
                binding: shader.uniforms.binding,
                resource: slot.uniforms.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: shader.frame_values.binding,
                resource: block_binding(blocks, shader.frame_values.size),
            },
        ];
        let samplers: Vec<wgpu::Sampler> = shader
            .samplers
            .iter()
            .map(|s: &crate::shader::SamplerBinding| self.sampler(s.filter, s.address))
            .collect();
        let views: Vec<&wgpu::TextureView> = (0..shader.textures.len())
            .map(|i| &read.get(i).copied().unwrap_or(empty).view)
            .collect();
        for (texture, view) in shader.textures.iter().zip(&views) {
            entries.push(wgpu::BindGroupEntry {
                binding: texture.binding,
                resource: wgpu::BindingResource::TextureView(view),
            });
        }
        for (sampler, made) in shader.samplers.iter().zip(&samplers) {
            entries.push(wgpu::BindGroupEntry {
                binding: sampler.binding,
                resource: wgpu::BindingResource::Sampler(made),
            });
        }
        if shader.buffers.len() > buffers.len() {
            return Err(Error::Frame("a program's buffers aren't bound".into()));
        }
        for (target, buffer) in shader.buffers.iter().zip(buffers) {
            entries.push(wgpu::BindGroupEntry {
                binding: target.binding,
                resource: buffer.buffer.as_entire_binding(),
            });
        }
        if let Entries::Compute {
            storage: written, ..
        } = &shader.entries
        {
            for (target, texture) in written.iter().zip(storage) {
                entries.push(wgpu::BindGroupEntry {
                    binding: target.binding,
                    resource: wgpu::BindingResource::TextureView(&texture.first_level),
                });
            }
        }
        Ok(self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("player program"),
            layout,
            entries: &entries,
        }))
    }
}

/// A binding of a block's first `size` bytes, at least the layout's minimum.
fn block_binding(buffer: &wgpu::Buffer, size: u32) -> wgpu::BindingResource<'_> {
    wgpu::BindingResource::Buffer(wgpu::BufferBinding {
        buffer,
        offset: 0,
        size: std::num::NonZeroU64::new(u64::from(size.max(16))),
    })
}

fn clear_attachment(view: &wgpu::TextureView) -> wgpu::RenderPassColorAttachment<'_> {
    wgpu::RenderPassColorAttachment {
        view,
        depth_slice: None,
        resolve_target: None,
        ops: wgpu::Operations {
            load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
            store: wgpu::StoreOp::Store,
        },
    }
}

/// The texture of `id`: the transparent one for 0, else a borrowed media texture or a made one.
fn lookup<'a>(
    empty: &'a Texture,
    textures: &'a [Option<Texture>],
    borrowed: &'a [Option<Texture>],
    id: u32,
) -> Result<&'a Texture, Error> {
    if id == 0 {
        return Ok(empty);
    }
    borrowed
        .get(id as usize)
        .and_then(Option::as_ref)
        .or_else(|| textures.get(id as usize).and_then(Option::as_ref))
        .ok_or(Error::MissingTexture(id))
}

fn buffer(buffers: &[Option<Buffer>], id: u32) -> Result<&Buffer, Error> {
    buffers
        .get(id as usize)
        .and_then(Option::as_ref)
        .ok_or_else(|| Error::Frame(format!("buffer {id} isn't made")))
}

fn store<T>(list: &mut Vec<Option<T>>, id: u32, value: Option<T>) {
    let index = id as usize;
    if list.len() <= index {
        list.resize_with(index + 1, || None);
    }
    list[index] = value;
}

fn take<T>(list: &mut [Option<T>], id: u32) -> Option<T> {
    list.get_mut(id as usize)?.take()
}

fn program_slot(programs: &mut [ProgramSlot], index: u32) -> Result<&mut ProgramSlot, Error> {
    programs.get_mut(index as usize).ok_or_else(|| {
        Error::Plan(format!(
            "the frame draws with program {index}, which isn't compiled"
        ))
    })
}

/// The command list's commands as `(op, fields)`.
fn split(words: &[u32]) -> Result<Vec<(u32, &[u32])>, Error> {
    let mut out = Vec::new();
    let mut at = 0;
    while at < words.len() {
        let length = *words
            .get(at + 1)
            .ok_or_else(|| Error::Frame("the command list ends inside a command".into()))?
            as usize;
        if length < 2 || at + length > words.len() {
            return Err(Error::Frame(
                "the command list has a malformed command".into(),
            ));
        }
        out.push((words[at], &words[at + 2..at + length]));
        at += length;
    }
    Ok(out)
}

fn fixed<const N: usize>(fields: &[u32]) -> Result<[u32; N], Error> {
    fields
        .get(..N)
        .and_then(|f| f.try_into().ok())
        .ok_or_else(|| Error::Frame("a command has too few fields".into()))
}

fn draw_fields(fields: &[u32]) -> Result<DrawFields<'_>, Error> {
    let [
        program,
        width,
        height,
        frame,
        values,
        target_count,
        texture_count,
    ] = fixed::<7>(fields)?;
    let (targets, rest) = fields[7..]
        .split_at_checked(target_count as usize)
        .ok_or_else(|| Error::Frame("a draw lists more targets than it has".into()))?;
    let textures = rest
        .get(..texture_count as usize)
        .ok_or_else(|| Error::Frame("a draw lists more textures than it has".into()))?;
    Ok(DrawFields {
        program,
        width,
        height,
        frame: frame as usize,
        values: values as usize,
        targets,
        textures,
    })
}

/// The bytes at `at`, `length` long, as far as the region goes (a short read at its end).
fn bytes_at(data: &[u8], at: usize, length: usize) -> &[u8] {
    let start = at.min(data.len());
    let end = at.saturating_add(length).min(data.len());
    &data[start..end]
}
