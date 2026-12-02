//! What frame values depend on (the loops whose iteration they read, the
//! textures whose sizes they read), and whether a loop item's size can vary
//! between the iterations of its loop.

use std::cell::RefCell;
use std::collections::BTreeSet;
use rustc_hash::{FxHashMap};

use crate::frame::{
    FrameCompiler, FrameInput, FrameProgram, FrameRef, FrameSource, InputFrom, StepKind,
};
use crate::passes::{FrameArg, SizeBase, TextureSize, TextureSource, TextureSources};

/// The loops and textures a frame value reads. Loops are named as plans name
/// them (`SimulationRef::id`), textures by `TextureSource::id`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FrameDeps {
    pub loops: BTreeSet<String>,
    pub textures: BTreeSet<String>,
}

/// Memoises `FrameDeps` per step of a frame program. Steps are only ever
/// appended, so a snapshot serves every step it contains.
#[derive(Default)]
pub struct DepsCache {
    program: RefCell<Option<FrameProgram>>,
    by_step: RefCell<FxHashMap<usize, FrameDeps>>,
}

impl DepsCache {
    pub fn deps(&self, frame: &FrameCompiler<'_>, reference: &FrameRef) -> FrameDeps {
        let stale = self
            .program
            .borrow()
            .as_ref()
            .is_none_or(|p| reference.step >= p.steps.len());
        if stale {
            *self.program.borrow_mut() = Some(frame.program());
        }
        if let Some(known) = self.by_step.borrow().get(&reference.step) {
            return known.clone();
        }
        let program = self.program.borrow();
        let program = program.as_ref().expect("snapshot taken above");
        let mut memo = FxHashMap::default();
        let deps = step_deps(program, reference.step, &mut memo);
        self.by_step
            .borrow_mut()
            .insert(reference.step, deps.clone());
        deps
    }
}

fn step_deps(
    program: &FrameProgram,
    index: usize,
    memo: &mut FxHashMap<usize, FrameDeps>,
) -> FrameDeps {
    if let Some(known) = memo.get(&index) {
        return known.clone();
    }
    let mut deps = FrameDeps::default();
    let mut inputs: Vec<&FrameInput> = Vec::new();
    match program.steps.get(index).map(|s| &s.kind) {
        Some(StepKind::Node(node)) => {
            inputs.extend(node.inputs.values());
            inputs.extend(node.operands.values().flatten());
        }
        Some(StepKind::Repeat(repeat)) => {
            inputs.push(&repeat.iterations);
            for item in &repeat.items {
                inputs.push(&item.initial);
                inputs.push(&item.next);
            }
        }
        Some(StepKind::Read { input, .. }) => inputs.push(input),
        Some(StepKind::Texel { size, level }) => {
            inputs.push(size);
            inputs.extend(level.iter());
        }
        None => {}
    }
    for input in inputs {
        add_input(program, input, &mut deps, memo);
    }
    memo.insert(index, deps.clone());
    deps
}

fn add_input(
    program: &FrameProgram,
    input: &FrameInput,
    deps: &mut FrameDeps,
    memo: &mut FxHashMap<usize, FrameDeps>,
) {
    match &input.from {
        InputFrom::Literal { .. } => {}
        InputFrom::Ref { reference } => {
            let inner = step_deps(program, reference.step, memo);
            deps.loops.extend(inner.loops);
            deps.textures.extend(inner.textures);
        }
        InputFrom::Source {
            source: FrameSource::Iteration(id),
        } => {
            deps.loops.insert(id.clone());
        }
        InputFrom::Source {
            source: FrameSource::TextureSize(id),
        } => {
            deps.textures.insert(id.clone());
        }
        InputFrom::Source { .. } => {}
        InputFrom::Loop { loop_id, .. } => {
            deps.loops.insert(loop_id.clone());
        }
    }
}

/// Whether the size of a loop's item is the same in every iteration of that
/// loop. Passes of an iteration read the item as the previous one drew it,
/// so a texel can be read at the same position only if both have the size.
pub struct SizeStability<'a, 'g> {
    sources: &'a TextureSources<'g>,
    frame: &'a FrameCompiler<'g>,
    deps: &'a DepsCache,
}

impl<'a, 'g> SizeStability<'a, 'g> {
    pub fn new(
        sources: &'a TextureSources<'g>,
        frame: &'a FrameCompiler<'g>,
        deps: &'a DepsCache,
    ) -> Self {
        Self {
            sources,
            frame,
            deps,
        }
    }

    /// Whether `size` can't vary between the iterations of `loop_id`: it reads
    /// neither the iteration of the loop nor a texture of it, directly or
    /// through the sizes of what it's made of. Unsure is not stable.
    pub fn stable(&self, loop_id: &str, size: &TextureSize) -> bool {
        self.size_stable(loop_id, size, &mut BTreeSet::new())
    }

    fn size_stable(
        &self,
        loop_id: &str,
        size: &TextureSize,
        visiting: &mut BTreeSet<String>,
    ) -> bool {
        match size {
            TextureSize::Pixels { width, height } => {
                self.arg_stable(loop_id, width, visiting)
                    && self.arg_stable(loop_id, height, visiting)
            }
            TextureSize::Scale { scale, of } => {
                if !self.arg_stable(loop_id, scale, visiting) {
                    return false;
                }
                match of {
                    SizeBase::Canvas => true,
                    SizeBase::Resource(id) => self.resource_stable(loop_id, id, visiting),
                }
            }
        }
    }

    fn arg_stable(&self, loop_id: &str, arg: &FrameArg, visiting: &mut BTreeSet<String>) -> bool {
        let reference = match arg {
            FrameArg::Literal(_) => return true,
            FrameArg::Frame(reference) => reference,
        };
        let needs = self.deps.deps(self.frame, reference);
        if needs.loops.contains(loop_id) {
            return false;
        }
        needs
            .textures
            .iter()
            .all(|id| self.resource_stable(loop_id, id, visiting))
    }

    fn resource_stable(&self, loop_id: &str, id: &str, visiting: &mut BTreeSet<String>) -> bool {
        // Reached again through itself: the cycle adds nothing the first visit doesn't see.
        if visiting.contains(id) {
            return true;
        }
        let Some(source) = self.sources.by_id(id) else {
            return false;
        };
        visiting.insert(id.to_owned());
        let stable = match &source {
            TextureSource::Loop(item) => {
                item.loop_ref.id() != loop_id && self.size_stable(loop_id, &item.size, visiting)
            }
            TextureSource::Render { size, .. } | TextureSource::State { size, .. } => {
                self.size_stable(loop_id, size, visiting)
            }
            _ => true,
        };
        visiting.remove(id);
        stable
    }
}
