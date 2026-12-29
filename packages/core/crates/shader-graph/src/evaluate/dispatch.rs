//! A compute zone's dispatch run whole, as one with a buffer or scattered item
//! is: what such an item holds is made by every invocation, in order, so it can't
//! be computed where it's read.

use std::rc::Rc;

use player_plan::max_domain;
use rustc_hash::FxHashMap;

use super::program::{Invocation, Pixel, Program};
use super::texture::{CpuTexture, Texels, scope_key, store_texel};
use super::{EvalError, Evaluator, MAX_TEXTURE_DIMENSION, Target, lanes};
use crate::nodes::cpu::Lanes;
use crate::passes::{
    BufferSource, DispatchDomain, FrameArg, LoopRead, SimulationRef, SimulationState, Size,
    SizeEnv, TextureSize, resolve_size,
};
use crate::types::{BufferElement, BufferMode, ScalarKind, Value, WgslType};
use crate::zones::{buffer_index_handle, texture_position_handle};

/// What a dispatch left.
pub(super) struct Dispatched {
    /// The texture items, by item id.
    pub textures: FxHashMap<String, Rc<CpuTexture>>,
    /// The buffer items' elements, by item id.
    pub buffers: FxHashMap<String, Rc<Vec<Value>>>,
}

/// The programs a buffer item's writes are computed by.
struct Writer {
    item: String,
    element: BufferElement,
    mode: BufferMode,
    value: Rc<Program>,
    index: Rc<Program>,
}

/// The components an element of `element` starts with.
fn identity(element: BufferElement, mode: BufferMode) -> Value {
    let word = mode.fill(element);
    let value = match element.ty().kind() {
        ScalarKind::I32 => f64::from(word as i32),
        ScalarKind::U32 => f64::from(word),
        _ => 0.0,
    };
    vec![value; element.ty().components()]
}

/// `value` written into `element` as `mode` combines them.
fn combine(element: &mut Value, value: &[f64], ty: WgslType, mode: BufferMode) {
    for (held, written) in element.iter_mut().zip(value) {
        *held = match mode {
            BufferMode::Write => *written,
            BufferMode::Min => held.min(*written),
            BufferMode::Max => held.max(*written),
            // Integers wrap, as in WGSL.
            BufferMode::Add if ty.kind() == ScalarKind::I32 => {
                f64::from((*held as i32).wrapping_add(*written as i32))
            }
            BufferMode::Add => f64::from((*held as u32).wrapping_add(*written as u32)),
        };
    }
}

impl Evaluator<'_> {
    /// The size a dispatch of workgroups covering `texels` each covers.
    pub(super) fn domain_size(
        &self,
        state: &SimulationState,
        domain: &DispatchDomain,
        texels: [u32; 2],
    ) -> Result<Size, EvalError> {
        match domain {
            DispatchDomain::Item(index) => {
                let item = state.items.get(*index).ok_or_else(|| {
                    EvalError("a compute zone has no item to dispatch over".to_owned())
                })?;
                self.size_of(&item.size, item.like.as_deref(), MAX_TEXTURE_DIMENSION)
            }
            DispatchDomain::Size(size) => {
                let size = self.size_of(size, None, u32::MAX)?;
                Ok(Size::new(
                    size.width.min(max_domain(texels[0])),
                    size.height.min(max_domain(texels[1])),
                ))
            }
        }
    }

    /// How many elements a buffer has now.
    pub(super) fn buffer_length(&self, buffer: &BufferSource) -> Result<u32, EvalError> {
        let size = TextureSize::Pixels {
            width: buffer.length().clone(),
            height: FrameArg::Literal(1.0),
        };
        let frame = |reference: &crate::frame::FrameRef| self.frame_value(reference);
        let resource = |_: &str| None;
        let env = SizeEnv {
            canvas: self.canvas(),
            resource: &resource,
            max_dimension: player_plan::MAX_BUFFER_BYTES / buffer.element().stride(),
            frame: Some(&frame),
        };
        resolve_size(&size, &env)
            .map(|size| size.width)
            .map_err(|error| EvalError(error.to_string()))
    }

    /// The element of `buffer` at `index`, clamped to the last.
    pub(super) fn buffer_element(
        &self,
        buffer: &BufferSource,
        index: f64,
    ) -> Result<Value, EvalError> {
        let elements = self.buffer_elements(buffer)?;
        if elements.is_empty() {
            return Err(EvalError(format!("no buffer \"{}\"", buffer.id())));
        }
        let at = (index.max(0.0) as usize).min(elements.len() - 1);
        Ok(elements[at].clone())
    }

    /// The elements `buffer` holds where it's read.
    pub(super) fn buffer_elements(
        &self,
        buffer: &BufferSource,
    ) -> Result<Rc<Vec<Value>>, EvalError> {
        let missing = || EvalError(format!("no buffer \"{}\"", buffer.id()));
        match buffer {
            BufferSource::Compute { zone, id, .. } => {
                let run = self.dispatched(zone)?;
                id.strip_prefix(&BufferSource::compute_id(zone, ""))
                    .and_then(|item| run.buffers.get(item))
                    .cloned()
                    .ok_or_else(missing)
            }
            BufferSource::State { .. } => Err(EvalError(
                "a simulation's state isn't evaluated on the CPU".to_owned(),
            )),
            BufferSource::Tracked { .. } => Err(EvalError(
                "tracked points come from the host, which the CPU evaluation has none of"
                    .to_owned(),
            )),
            BufferSource::Loop {
                buffer: pair,
                read,
                loop_ref,
                ..
            } => {
                let items = match read {
                    LoopRead::Final => self.run_loop(loop_ref)?,
                    _ => self
                        .current_scope()
                        .get(&loop_ref.id())
                        .map(|l| l.items.clone())
                        .ok_or_else(missing)?,
                };
                items.buffers.get(pair).cloned().ok_or_else(missing)
            }
        }
    }

    /// The compute zone `zone`, run once per scope.
    pub(super) fn dispatched(&self, zone: &SimulationRef) -> Result<Rc<Dispatched>, EvalError> {
        let scope = self.current_scope();
        let key = format!("{}@{}", zone.id(), scope_key(&scope));
        if let Some(found) = self.dispatches.borrow().get(&key) {
            return Ok(found.clone());
        }
        let running = format!("dispatch:{key}");
        if !self.sizing.borrow_mut().insert(running.clone()) {
            return Err(EvalError(
                "a compute zone's buffers can't depend on themselves".to_owned(),
            ));
        }
        let run = self.run_dispatch(zone);
        self.sizing.borrow_mut().remove(&running);
        let run = Rc::new(run?);
        self.dispatches.borrow_mut().insert(key, run.clone());
        Ok(run)
    }

    fn run_dispatch(&self, zone: &SimulationRef) -> Result<Dispatched, EvalError> {
        let not_zone = || EvalError(format!("\"{}\" isn't a compute zone", zone.zone));
        let state = self
            .sources
            .compute_state(&zone.path, &zone.zone)
            .ok_or_else(not_zone)?;
        let dispatch = self.sources.compute_dispatch(&state).ok_or_else(not_zone)?;
        let node = self
            .sources
            .instance(&zone.path)
            .and_then(|i| i.zones.zones.get(&zone.zone).map(|z| z.output_id.clone()))
            .ok_or_else(not_zone)?;
        let program = |handle: &str| {
            self.program(&Target {
                path: zone.path.clone(),
                node: node.clone(),
                handle: handle.to_owned(),
                input: true,
            })
        };
        let domain = self.domain_size(&state, &dispatch.domain, dispatch.texels)?;
        let mut textures = Vec::with_capacity(state.items.len());
        for item in &state.items {
            let size = self.size_of(&item.size, item.like.as_deref(), MAX_TEXTURE_DIMENSION)?;
            self.sizes
                .borrow_mut()
                .insert(item.texture.clone(), (size, 1));
            let texture = self.new_texture(size, 1, item.format, Texels::Empty);
            let position = match self.sources.is_scattered(&state, &item.item.id) {
                true => Some(program(&texture_position_handle(&item.item.id))?),
                false => None,
            };
            textures.push((item, program(&item.item.id)?, position, texture));
        }
        let mut writers = Vec::with_capacity(state.buffers.len());
        let mut buffers = Vec::with_capacity(state.buffers.len());
        for buffer in &state.buffers {
            let source = BufferSource::Compute {
                id: BufferSource::compute_id(&state.reference, &buffer.item.id),
                zone: state.reference.clone(),
                element: buffer.element,
                length: buffer.length.clone(),
            };
            let length = self.buffer_length(&source)? as usize;
            buffers.push(vec![identity(buffer.element, buffer.mode); length]);
            writers.push(Writer {
                item: buffer.item.id.clone(),
                element: buffer.element,
                mode: buffer.mode,
                value: program(&buffer.item.id)?,
                index: program(&buffer_index_handle(&buffer.item.id))?,
            });
        }
        // Workgroup memory makes every invocation of a workgroup run.
        let lockstep = textures
            .iter()
            .any(|(_, p, at, _)| p.workgroup || at.as_ref().is_some_and(|at| at.workgroup))
            || writers
                .iter()
                .any(|w| w.value.workgroup || w.index.workgroup);
        let [wx, wy] = dispatch.workgroup;
        let [tx, ty] = dispatch.texels.map(|t| t.max(1));
        let extent = [f64::from(domain.width), f64::from(domain.height)];
        for gy in 0..domain.height.div_ceil(ty) {
            for gx in 0..domain.width.div_ceil(tx) {
                let mut pixels = Vec::new();
                // The invocation of each pixel that writes, and the texel it writes.
                let mut writes = Vec::new();
                for ly in 0..wy {
                    for lx in 0..wx {
                        let texel = [gx * tx + lx.min(tx - 1), gy * ty + ly.min(ty - 1)];
                        let owns = lx < tx
                            && ly < ty
                            && texel[0] < domain.width
                            && texel[1] < domain.height;
                        if !owns && !lockstep {
                            continue;
                        }
                        writes.push(owns.then_some(texel));
                        pixels.push(Pixel {
                            uv: [
                                (f64::from(texel[0]) + 0.5) / extent[0],
                                1.0 - (f64::from(texel[1]) + 0.5) / extent[1],
                            ],
                            invocation: Invocation {
                                texel: [f64::from(texel[0]), f64::from(texel[1])],
                                local: [f64::from(lx), f64::from(ly)],
                                workgroup: [f64::from(gx), f64::from(gy)],
                                local_index: f64::from(ly * wx + lx),
                                workgroup_size: [f64::from(wx), f64::from(wy)],
                                domain: extent,
                            },
                        });
                    }
                }
                let run = |program: &Program| program.run(self, extent, &pixels);
                for (item, program, position, texture) in &textures {
                    let positions = position.as_ref().map(|p| run(p));
                    for (pixel, (value, texel)) in run(program).iter().zip(&writes).enumerate() {
                        let Some(mut at) = *texel else { continue };
                        if let Some(positions) = &positions {
                            let to = positions[pixel].as_slice();
                            if to.iter().any(|c| *c < 0.0) {
                                continue;
                            }
                            at = [to[0] as u32, to[1] as u32];
                        }
                        let [x, y] = at;
                        if x < texture.size.width && y < texture.size.height {
                            let stored = store_texel(value.as_slice(), item.ty, item.format);
                            texture.cache.borrow_mut().set(x, y, lanes(&stored));
                        }
                    }
                }
                let written: Vec<(Vec<Lanes>, Vec<Lanes>)> = writers
                    .iter()
                    .map(|w| (run(&w.value), run(&w.index)))
                    .collect();
                for (pixel, texel) in writes.iter().enumerate() {
                    if texel.is_none() {
                        continue;
                    }
                    for ((writer, (values, indices)), elements) in
                        writers.iter().zip(&written).zip(&mut buffers)
                    {
                        let index = indices[pixel].as_slice().first().copied().unwrap_or(0.0);
                        if let Some(element) = elements.get_mut(index as usize) {
                            combine(
                                element,
                                values[pixel].as_slice(),
                                writer.element.ty(),
                                writer.mode,
                            );
                        }
                    }
                }
            }
        }
        Ok(Dispatched {
            buffers: writers
                .into_iter()
                .zip(buffers.into_iter().map(Rc::new))
                .map(|(w, elements)| (w.item, elements))
                .collect(),
            textures: textures
                .into_iter()
                .map(|(item, _, _, texture)| (item.item.id.clone(), Rc::new(texture)))
                .collect(),
        })
    }
}
