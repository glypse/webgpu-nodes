//! A kept pass whose textures are sized by other steps of the frame program than when it was made.
//!
//! A pass's code depends on a texture's size only through whether two sizes are the same
//! (`same_size`), so a pass made from the same graph holds when what it carries of sizes is the
//! same but for the numbers of the steps they name, as long as the numbers stand for each other
//! one to one: two sizes that were the same step still are, two that were not still are not.
//! `Renumbering` collects the pairs of numbers, and `patch` writes the new ones into the pass.
//!
//! Every place a pass keeps a size, or a texture or state with one, is visited by `Sizes`, which
//! names each field of what it visits, so a field added to those types is a compile error here
//! until it is read.

use std::rc::Rc;

use rustc_hash::FxHashMap;

use super::generate::{PassReads, ShaderSource, TextureRead};
use super::target::ShaderTarget;
use crate::passes::{
    BufferItem, FrameArg, KeptBuffer, LoopSource, RenderDraw, SimulationState, StateItem,
    TextureResolution, TextureSize, TextureSource,
};

/// Visits the number of every frame step a size is made from, in everything the type holds of
/// textures and states.
pub(super) trait Sizes {
    fn sizes(&mut self, visit: &mut dyn FnMut(&mut usize));
}

impl Sizes for FrameArg {
    fn sizes(&mut self, visit: &mut dyn FnMut(&mut usize)) {
        match self {
            Self::Literal(_) => {}
            Self::Frame(reference) => visit(&mut reference.step),
        }
    }
}

impl Sizes for TextureSize {
    fn sizes(&mut self, visit: &mut dyn FnMut(&mut usize)) {
        match self {
            Self::Scale { scale, of: _ } => scale.sizes(visit),
            Self::Pixels { width, height } => {
                width.sizes(visit);
                height.sizes(visit);
            }
        }
    }
}

/// The sizes a source holds itself, and the texture its size is relative to, which holds more.
fn own_sizes<'a>(
    source: &'a mut TextureSource,
    visit: &mut dyn FnMut(&mut usize),
) -> Option<&'a mut Rc<TextureSource>> {
    match source {
        TextureSource::Media {
            id: _,
            asset: _,
            video: _,
            time: _,
        } => None,
        TextureSource::Render {
            id: _,
            target: _,
            size,
            format: _,
            mips: _,
            draw,
        } => {
            size.sizes(visit);
            let RenderDraw {
                path: _,
                node: _,
                run: _,
                like,
            } = draw.as_mut()?;
            like.as_mut()
        }
        TextureSource::State {
            id: _,
            texture: _,
            read: _,
            format: _,
            size,
            simulation: _,
        } => {
            size.sizes(visit);
            None
        }
        TextureSource::Loop(LoopSource {
            id: _,
            texture: _,
            read: _,
            format: _,
            size,
            loop_ref: _,
        }) => {
            size.sizes(visit);
            None
        }
        TextureSource::Compute {
            id: _,
            zone: _,
            item: _,
            format: _,
            size,
        } => {
            size.sizes(visit);
            None
        }
        TextureSource::Array {
            id: _,
            node: _,
            handle: _,
            length: _,
        }
        | TextureSource::Empty => None,
    }
}

impl Sizes for TextureSource {
    /// A chain of `like` textures is as long as the chain of Render Textures: walked, not recursed.
    fn sizes(&mut self, visit: &mut dyn FnMut(&mut usize)) {
        let mut next = own_sizes(self, visit);
        while let Some(like) = next {
            next = own_sizes(Rc::make_mut(like), visit);
        }
    }
}

impl Sizes for StateItem {
    fn sizes(&mut self, visit: &mut dyn FnMut(&mut usize)) {
        let Self {
            item: _,
            ty: _,
            format: _,
            size,
            like,
            texture: _,
        } = self;
        size.sizes(visit);
        if let Some(like) = like {
            Rc::make_mut(like).sizes(visit);
        }
    }
}

impl Sizes for SimulationState {
    fn sizes(&mut self, visit: &mut dyn FnMut(&mut usize)) {
        let Self {
            reference: _,
            id: _,
            items,
            buffers,
            kept_buffers,
        } = self;
        for item in items {
            item.sizes(visit);
        }
        for BufferItem {
            item: _,
            element: _,
            mode: _,
            length,
        } in buffers
        {
            length.sizes(visit);
        }
        for KeptBuffer {
            item: _,
            element: _,
            length,
            buffer: _,
        } in kept_buffers
        {
            length.sizes(visit);
        }
    }
}

impl Sizes for ShaderTarget {
    /// A compute zone's dispatch holds sizes too: `Renumbering::target` keeps it to equal ones.
    fn sizes(&mut self, visit: &mut dyn FnMut(&mut usize)) {
        match self {
            Self::Socket(_) | Self::RenderTexture(_) | Self::ComputeZone(_) => {}
            Self::Simulation(target) => {
                for item in &mut target.items {
                    item.sizes(visit);
                }
            }
            Self::Loop(target) => {
                for item in &mut target.items {
                    item.sizes(visit);
                }
            }
        }
    }
}

/// `value` with the numbers of its sizes' steps all the same, to tell what else differs.
fn blanked<T: Sizes + Clone>(value: &T) -> T {
    let mut copy = value.clone();
    copy.sizes(&mut |step| *step = 0);
    copy
}

fn numbers<T: Sizes + Clone>(value: &T) -> Vec<usize> {
    let mut copy = value.clone();
    let mut found = Vec::new();
    copy.sizes(&mut |step| found.push(*step));
    found
}

/// What the kept pass held, and what the plan being made has now, of what a pass holds of sizes:
/// each pair names the same thing in the two plans.
#[derive(Default)]
pub(super) struct Renumbering<'a> {
    sizes: Vec<(&'a TextureSize, &'a TextureSize)>,
    sources: Vec<(&'a TextureSource, &'a TextureSource)>,
    states: Vec<(&'a SimulationState, &'a SimulationState)>,
    targets: Vec<(&'a ShaderTarget, &'a ShaderTarget)>,
    /// Whether any pair differs: otherwise nothing is renumbered.
    differs: bool,
}

impl<'a> Renumbering<'a> {
    pub(super) fn size(&mut self, kept: &'a TextureSize, now: &'a TextureSize) {
        self.differs |= kept != now;
        self.sizes.push((kept, now));
    }

    pub(super) fn source(&mut self, kept: &'a TextureSource, now: &'a TextureSource) {
        self.differs |= kept != now;
        self.sources.push((kept, now));
    }

    pub(super) fn state(&mut self, kept: &'a SimulationState, now: &'a SimulationState) {
        self.differs |= kept != now;
        self.states.push((kept, now));
    }

    /// Whether the targets are the same but for numbers; `false` for a compute zone's, which
    /// has to be the same.
    pub(super) fn target(&mut self, kept: &'a ShaderTarget, now: &'a ShaderTarget) -> bool {
        // A compute zone's dispatch holds sizes of its own, and what a loop's item is read as
        // depends on whether its size is the same in every iteration (`SizeStability`), which
        // the step's number doesn't say.
        if matches!(kept, ShaderTarget::ComputeZone(_) | ShaderTarget::Loop(_)) && kept != now {
            return false;
        }
        self.differs |= kept != now;
        self.targets.push((kept, now));
        true
    }

    pub(super) fn differs(&self) -> bool {
        self.differs
    }

    /// The map from the kept pass's numbers to the new ones, if each pair is the same but for
    /// numbers and the numbers stand for each other one to one.
    pub(super) fn map(&self) -> Option<StepMap> {
        let mut map = StepMap::default();
        let mut pairs = |kept: Vec<usize>, now: Vec<usize>| {
            kept.len() == now.len() && kept.into_iter().zip(now).all(|(k, n)| map.add(k, n))
        };
        for &(kept, now) in &self.sizes {
            if blanked(kept) != blanked(now) || !pairs(numbers(kept), numbers(now)) {
                return None;
            }
        }
        for &(kept, now) in &self.sources {
            if blanked(kept) != blanked(now) || !pairs(numbers(kept), numbers(now)) {
                return None;
            }
        }
        for &(kept, now) in &self.states {
            if blanked(kept) != blanked(now) || !pairs(numbers(kept), numbers(now)) {
                return None;
            }
        }
        for &(kept, now) in &self.targets {
            if blanked(kept) != blanked(now) || !pairs(numbers(kept), numbers(now)) {
                return None;
            }
        }
        Some(map)
    }
}

/// Step numbers of the kept pass, and the numbers of the steps that stand for them now.
#[derive(Default)]
pub(super) struct StepMap {
    now: FxHashMap<usize, usize>,
    kept: FxHashMap<usize, usize>,
}

impl StepMap {
    fn add(&mut self, kept: usize, now: usize) -> bool {
        match self.now.get(&kept) {
            Some(&known) => known == now,
            None => {
                if self.kept.get(&now).is_some_and(|&other| other != kept) {
                    return false;
                }
                self.now.insert(kept, now);
                self.kept.insert(now, kept);
                true
            }
        }
    }

    /// Writes the new numbers into everything `source` holds of sizes; `false` if it holds a
    /// number the pass's other sizes didn't show.
    fn write(&self, value: &mut impl Sizes) -> bool {
        let mut complete = true;
        value.sizes(&mut |step| match self.now.get(step) {
            Some(&now) => *step = now,
            None => complete = false,
        });
        complete
    }

    fn write_reads(&self, reads: &mut [TextureRead]) -> bool {
        reads
            .iter_mut()
            .all(|read| match Rc::make_mut(&mut read.source) {
                TextureResolution::Source(source) => self.write(source),
                TextureResolution::Invalid { reason: _, edge: _ } => true,
            })
    }

    /// `source` with its sizes' numbers written, if they all are known and no texture it reads
    /// is a loop's item, whose reading depends on its size's step (`SizeStability`).
    pub(super) fn patch(&self, source: &ShaderSource) -> Option<ShaderSource> {
        if source
            .textures
            .iter()
            .any(|binding| matches!(binding.source, TextureSource::Loop(_)))
            || source.reads.states.iter().any(|read| read.looping)
        {
            return None;
        }
        let mut source = source.clone();
        let ShaderSource {
            fragment: _,
            uniforms: _,
            line_map: _,
            textures,
            buffers: _,
            samplers: _,
            targets: _,
            simulation: _,
            frame_values: _,
            copies_texture: _,
            uniform_inputs: _,
            custom_nodes: _,
            dev_nodes: _,
            unroll_refused: _,
            custom_refused: _,
            reads,
            workgroup_memory: _,
        } = &mut source;
        let mut complete = textures
            .iter_mut()
            .all(|binding| self.write(&mut binding.source));
        let PassReads {
            frame: _,
            root: _,
            textures: read,
            buffers: _,
            fingerprints,
            states,
        } = reads;
        complete &= self.write_reads(read);
        for group in fingerprints.iter_mut() {
            let mut copy: Vec<TextureRead> = group.iter().cloned().collect();
            complete &= self.write_reads(&mut copy);
            *group = copy.into();
        }
        for kept in states.iter_mut() {
            if let Some(state) = &mut kept.state {
                complete &= self.write(state);
            }
        }
        complete.then_some(source)
    }
}
