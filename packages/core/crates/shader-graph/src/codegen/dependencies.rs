//! What frame values depend on (the loops whose iteration they read, the
//! textures whose sizes they read), and whether a loop item's size can vary
//! between the iterations of its loop.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;

use crate::frame::{
    FrameCompiler, FrameInput, FrameRef, FrameSource, FrameStep, InputFrom, StepKind,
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
/// appended, so a step's deps never change once known.
#[derive(Default)]
pub struct DepsCache {
    by_step: RefCell<Vec<Option<Rc<FrameDeps>>>>,
}

impl DepsCache {
    /// A cache starting with what `known` holds, by step.
    pub fn with(known: Vec<Option<Rc<FrameDeps>>>) -> Self {
        Self {
            by_step: RefCell::new(known),
        }
    }

    /// What it found, by step.
    pub fn take(&self) -> Vec<Option<Rc<FrameDeps>>> {
        std::mem::take(&mut self.by_step.borrow_mut())
    }

    pub fn deps(&self, frame: &FrameCompiler<'_>, reference: &FrameRef) -> Rc<FrameDeps> {
        if let Some(Some(known)) = self.by_step.borrow().get(reference.step) {
            return known.clone();
        }
        let mut known = self.by_step.borrow_mut();
        frame.with_steps(|steps| step_deps(steps, reference.step, &mut known))
    }
}

/// The inputs of a step that read something a frame value can depend on.
fn step_inputs(step: &FrameStep) -> impl Iterator<Item = &FrameInput> {
    let (a, b, c): (Vec<&FrameInput>, _, _) = match step.kind() {
        StepKind::Node(node) => (
            Vec::new(),
            Some(node.inputs.values().chain(node.operands.values().flatten())),
            None,
        ),
        StepKind::Repeat(repeat) => (
            std::iter::once(&repeat.iterations)
                .chain(repeat.items.iter().flat_map(|i| [&i.initial, &i.next]))
                .collect(),
            None,
            None,
        ),
        StepKind::Read { input, .. } => (Vec::new(), None, Some(input)),
        StepKind::Texel { size, level } => (
            std::iter::once(size).chain(level.iter()).collect(),
            None,
            None,
        ),
    };
    a.into_iter().chain(b.into_iter().flatten()).chain(c)
}

/// The deps of step `index`, walking the steps it reads with an explicit
/// stack (chains of steps are thousands long) and keeping every step's.
/// Steps read only earlier steps, so the walk ends. Steps reading nothing
/// that matters share one empty set.
fn step_deps(
    steps: &[Rc<FrameStep>],
    index: usize,
    memo: &mut Vec<Option<Rc<FrameDeps>>>,
) -> Rc<FrameDeps> {
    if memo.len() < steps.len() {
        memo.resize(steps.len(), None);
    }
    let empty = Rc::new(FrameDeps::default());
    let mut stack = vec![index];
    while let Some(&at) = stack.last() {
        if memo.get(at).is_some_and(Option::is_some) {
            stack.pop();
            continue;
        }
        let Some(step) = steps.get(at) else {
            stack.pop();
            continue;
        };
        let pending = stack.len();
        for input in step_inputs(step) {
            if let InputFrom::Ref { reference } = &input.from
                && reference.step < at
                && memo[reference.step].is_none()
            {
                stack.push(reference.step);
            }
        }
        if stack.len() > pending {
            continue;
        }
        stack.pop();
        // Most steps read what one of their inputs does: share its set then.
        let mut deps = empty.clone();
        let add = |deps: &mut Rc<FrameDeps>, more: &FrameDeps| {
            if more.loops.is_subset(&deps.loops) && more.textures.is_subset(&deps.textures) {
                return;
            }
            let own = Rc::make_mut(deps);
            own.loops.extend(more.loops.iter().cloned());
            own.textures.extend(more.textures.iter().cloned());
        };
        for input in step_inputs(step) {
            match &input.from {
                InputFrom::Ref { reference } => {
                    let Some(Some(inner)) = memo.get(reference.step) else {
                        continue;
                    };
                    if deps.loops.is_empty() && deps.textures.is_empty() {
                        deps = inner.clone();
                    } else if !Rc::ptr_eq(&deps, inner) {
                        add(&mut deps, inner);
                    }
                }
                InputFrom::Source {
                    source: FrameSource::Iteration(id),
                }
                | InputFrom::Loop { loop_id: id, .. } => {
                    if !deps.loops.contains(id) {
                        Rc::make_mut(&mut deps).loops.insert(id.clone());
                    }
                }
                InputFrom::Source {
                    source: FrameSource::TextureSize(id) | FrameSource::BufferLength(id),
                } => {
                    if !deps.textures.contains(id) {
                        Rc::make_mut(&mut deps).textures.insert(id.clone());
                    }
                }
                InputFrom::Literal { .. } | InputFrom::Source { .. } => {}
            }
        }
        memo[at] = Some(deps);
    }
    memo.get(index).cloned().flatten().unwrap_or(empty)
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
