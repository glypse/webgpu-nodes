//! A compiled evaluation: a pixel program of the shared engine, and what its
//! host steps stand for. A run computes a batch: any number of pixels, or
//! every invocation of a workgroup.

use std::cell::RefCell;
use std::collections::BTreeMap;

use frame_ir::pixel::{PixelHost, PixelProgram};
use frame_ir::{In, Run};

use crate::nodes::cpu::Lanes;
use crate::passes::{BufferSource, LoopSource, TextureResolution};
use crate::types::{CpuCtx, CpuFn, CpuInputs, NodeData, NodeInputDef, Value, WgslType};

use super::{EvalError, Evaluator};

/// The registers a run gives each element: the pixel's UV, then what a compute
/// zone's invocation reads (the texel, its local and workgroup ids, its local
/// index, the workgroup and domain sizes).
pub const UV: u32 = 0;
pub const INVOCATION_TEXEL: u32 = 1;
pub const INVOCATION_LOCAL: u32 = 2;
pub const INVOCATION_WORKGROUP: u32 = 3;
pub const INVOCATION_LOCAL_INDEX: u32 = 4;
pub const INVOCATION_WORKGROUP_SIZE: u32 = 5;
pub const INVOCATION_DOMAIN_SIZE: u32 = 6;
/// The registers above: a program's own come after them.
pub const RESERVED_REGISTERS: u32 = 7;

/// One element of a batch.
#[derive(Clone, Copy, Debug, Default)]
pub struct Pixel {
    pub uv: [f64; 2],
    pub invocation: Invocation,
}

impl Pixel {
    /// A pixel outside a compute zone.
    pub fn at(uv: [f64; 2]) -> Self {
        Self {
            uv,
            ..Self::default()
        }
    }
}

/// The invocation a compute zone's texel is computed by, as its nodes read it.
#[derive(Clone, Copy, Debug, Default)]
pub struct Invocation {
    pub texel: [f64; 2],
    pub local: [f64; 2],
    pub workgroup: [f64; 2],
    pub local_index: f64,
    pub workgroup_size: [f64; 2],
    pub domain: [f64; 2],
}

/// A node computed by its `cpu` function, its inputs read from the step's arguments by index.
pub struct GenericStep {
    pub cpu: CpuFn,
    pub data: NodeData,
    pub input_types: BTreeMap<String, WgslType>,
    pub output_types: BTreeMap<String, WgslType>,
    pub output_type: WgslType,
    pub resolved_inputs: Vec<NodeInputDef>,
    pub params: BTreeMap<String, Vec<f64>>,
    pub inputs: Vec<(String, usize)>,
    pub operands: Vec<(String, Vec<usize>)>,
    pub present: Vec<String>,
    /// The outputs, in the order of the step's.
    pub outs: Vec<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SizeOutput {
    Size,
    Texel,
    Levels,
}

/// What a host step computes, and the arguments it takes.
pub enum HostStep {
    /// The value, as another type.
    Coerce(WgslType),
    /// Display Gamut Clip of a colour.
    Gamut(graph_math::color::ColorSpace),
    Generic(Box<GenericStep>),
    /// Reports an error when run: what the evaluation reached can't be evaluated. No arguments.
    Fail(String),
    /// A texture as the colour it shows at a UV.
    TextureColor {
        texture: TextureResolution,
        ty: WgslType,
    },
    /// Sample Texture: the UV, the interpolation, the extension and the level.
    Sample {
        texture: TextureResolution,
        alpha: bool,
    },
    /// Load Texel: the level and the texel.
    Load {
        texture: TextureResolution,
        ty: WgslType,
    },
    /// Texture Size: the level.
    Size {
        texture: TextureResolution,
        output: SizeOutput,
    },
    /// Read Buffer: the index.
    BufferRead(BufferSource),
    /// Buffer Length. No arguments.
    BufferLength(BufferSource),
    /// The iteration of the Repeat Passes loop around what's computed. No arguments.
    LoopIteration {
        loop_id: String,
        zone: String,
    },
    /// An item of a Repeat Passes boundary at a UV.
    LoopItem {
        read: LoopSource,
        ty: WgslType,
    },
}

pub struct Program {
    pub pixels: PixelProgram,
    /// What each host step computes, by its id.
    pub hosts: Vec<HostStep>,
    pub result: In,
    /// The type of the output computed, if it's a node's output that has one.
    pub result_type: Option<WgslType>,
    /// Whether it has workgroup memory: then its batch is a whole workgroup.
    pub workgroup: bool,
    /// Finished runs and the number of elements they're for, reused.
    pub pool: RefCell<Vec<(usize, Run)>>,
}

impl Program {
    /// The value of each of `pixels`, of a canvas of `resolution`.
    pub fn run(&self, ev: &Evaluator<'_>, resolution: [f64; 2], pixels: &[Pixel]) -> Vec<Lanes> {
        let count = pixels.len();
        let kept = {
            let mut pool = self.pool.borrow_mut();
            let at = pool.iter().position(|(n, _)| *n == count);
            at.map(|at| pool.swap_remove(at).1)
        };
        let mut run = kept.unwrap_or_else(|| self.pixels.run_state(count));
        for (i, Pixel { uv, invocation }) in pixels.iter().enumerate() {
            run.set(UV, i, Lanes::of(uv));
            run.set(INVOCATION_TEXEL, i, Lanes::of(&invocation.texel));
            run.set(INVOCATION_LOCAL, i, Lanes::of(&invocation.local));
            run.set(INVOCATION_WORKGROUP, i, Lanes::of(&invocation.workgroup));
            let index = Lanes::scalar(invocation.local_index);
            run.set(INVOCATION_LOCAL_INDEX, i, index);
            let size = Lanes::of(&invocation.workgroup_size);
            run.set(INVOCATION_WORKGROUP_SIZE, i, size);
            run.set(INVOCATION_DOMAIN_SIZE, i, Lanes::of(&invocation.domain));
        }
        let host = Host {
            ev,
            steps: &self.hosts,
            resolution,
        };
        self.pixels.run(&mut run, &host);
        let values = (0..count).map(|i| run.value(self.result, i)).collect();
        self.pool.borrow_mut().push((count, run));
        values
    }
}

struct Host<'a, 'm> {
    ev: &'a Evaluator<'m>,
    steps: &'a [HostStep],
    resolution: [f64; 2],
}

impl PixelHost for Host<'_, '_> {
    fn call(&self, id: u32, args: &[Lanes], outs: &mut [Lanes]) {
        let (ev, resolution) = (self.ev, self.resolution);
        let first = |arg: usize| component(&args[arg], 0);
        let pair = |arg: usize| [component(&args[arg], 0), component(&args[arg], 1)];
        let value = match &self.steps[id as usize] {
            HostStep::Generic(step) => return run_generic(step, args, outs),
            HostStep::Fail(message) => {
                ev.record(EvalError(message.clone()));
                outs[0] = Lanes::scalar(0.0);
                return;
            }
            HostStep::Coerce(ty) => {
                outs[0] = args[0].coerce((*ty).into());
                return;
            }
            HostStep::Gamut(space) => {
                outs[0] = gamut_clip(args[0], *space);
                return;
            }
            HostStep::BufferRead(buffer) => {
                ev.or_fail(ev.buffer_element(buffer, first(0)), vec![0.0])
            }
            HostStep::BufferLength(buffer) => {
                let length = ev.buffer_length(buffer).map(|n| vec![f64::from(n)]);
                ev.or_fail(length, vec![0.0])
            }
            HostStep::TextureColor { texture, ty } => {
                ev.texture_color(texture, pair(0), resolution, *ty)
            }
            HostStep::Sample { texture, alpha } => {
                let (interpolation, extension) = (first(1) as i64, first(2) as i64);
                let sampled = ev.sample_node(
                    texture,
                    resolution,
                    pair(0),
                    interpolation,
                    extension,
                    first(3),
                );
                let color = ev.or_fail(sampled, vec![0.0; 4]);
                if *alpha {
                    vec![color.get(3).copied().unwrap_or(0.0)]
                } else {
                    color
                }
            }
            HostStep::Load { texture, ty } => {
                let loaded =
                    ev.load_texel_node(texture, resolution, first(0), args[1].as_slice(), *ty);
                ev.or_fail(loaded, vec![0.0; 4])
            }
            HostStep::Size { texture, output } => {
                let size = ev.texture_size_node(texture, resolution, *output, first(0));
                ev.or_fail(size, vec![0.0])
            }
            HostStep::LoopIteration { loop_id, zone } => {
                ev.or_fail(ev.loop_iteration(loop_id, zone), vec![0.0])
            }
            HostStep::LoopItem { read, ty } => {
                ev.or_fail(ev.loop_item(read, pair(0), *ty), vec![0.0])
            }
        };
        outs[0] = Lanes::of(&value);
    }
}

/// Component `i`, zero when it has none.
fn component(value: &Lanes, i: usize) -> f64 {
    if i < value.n { value.v[i] } else { 0.0 }
}

/// Display Gamut Clip of a colour.
pub fn gamut_clip(c: Lanes, space: graph_math::color::ColorSpace) -> Lanes {
    let at = |i: usize| component(&c, i);
    let clipped =
        graph_math::color::clip_to_gamut(graph_math::color::Rgb::new(at(0), at(1), at(2)), space);
    Lanes {
        v: [clipped.r, clipped.g, clipped.b, 0.0],
        n: 3,
    }
}

struct GenericInputs<'a> {
    step: &'a GenericStep,
    args: &'a [Lanes],
}

impl CpuInputs for GenericInputs<'_> {
    fn input(&self, id: &str) -> Value {
        match self.step.inputs.iter().find(|(i, _)| i == id) {
            Some((_, arg)) => self.args[*arg].to_vec(),
            // Not read while compiling: the inputs a node reads don't depend on their values.
            None => vec![0.0; self.step.input_types.get(id).map_or(1, |t| t.components())],
        }
    }

    fn operands(&self, id: &str) -> Vec<Value> {
        self.step
            .operands
            .iter()
            .find(|(i, _)| i == id)
            .map(|(_, args)| args.iter().map(|arg| self.args[*arg].to_vec()).collect())
            .unwrap_or_default()
    }

    fn is_present(&self, id: &str) -> bool {
        self.step.present.iter().any(|p| p == id)
    }
}

fn run_generic(step: &GenericStep, args: &[Lanes], outs: &mut [Lanes]) {
    let outputs = (step.cpu)(&CpuCtx {
        inputs: &GenericInputs { step, args },
        input_types: &step.input_types,
        output_types: &step.output_types,
        output_type: step.output_type,
        resolved_inputs: &step.resolved_inputs,
        data: &step.data,
        params: &step.params,
    });
    for (id, out) in step.outs.iter().zip(outs) {
        *out = outputs
            .get(id)
            .map_or_else(|| Lanes::scalar(0.0), |v| Lanes::of(v));
    }
}
