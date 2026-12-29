//! Records one frame's commands: the walk of the render plan (sizes, loops,
//! pooled and persistent textures, state, media requests and the draws), as
//! the TypeScript player's `PlanWalk`, `SimulationState` and `CompiledProgram`
//! do. Creates and requests are emitted as the walk makes them; draws and mip
//! levels after it, in order; frees last.

use std::rc::Rc;

use player_plan::{
    Arg, BufferCopy, DispatchOver, Format, Loop, LoopRead, MAX_BUFFER_BYTES, Node, Pass, Resource,
    Source as Bound, TARGET, VideoEnd, max_domain,
};

use crate::commands::{
    BIND_BUFFERS, COLOUR_DISPLAY_P3, COLOUR_SRGB, COPY_BUFFER, DISPATCH, DRAW, DRAW_SURFACE,
    FILL_BUFFER, GENERATE_MIPS, MEDIA_VIDEO, MEDIA_WAIT, PRESENT, REQUEST_MEDIA, TARGET_SURFACE,
    TARGET_TEXTURE, WRITE_ARRAY, WRITE_BUFFER, WRITE_UNIFORMS,
};
use crate::player::{
    COMPUTE, ColourSpace, Dims, DrawRec, ERR_INVALID, ERR_RECURSIVE_LOOP, FrameInputs, ItemRun,
    Loaded, OWN_POOL, Pair, Player, Present, PresentTo, Spec, Step, StepKind, StepRecord,
    VideoSample, align_to, mip_levels, pixels, store_components,
};
use crate::reuse::{mix, mix_bytes};

/// The bytes of each point of a tracked set's buffer: a `vec4f`.
const TRACKED_STRIDE: u32 = 16;

/// The linear format the walk draws into, and the readback format.
const LINEAR: Format = Format::Rgba16Float;
const READBACK: Format = Format::Rgba8Unorm;

/// The signature tags of a video's texture: the sample it shows, the sample of no time, and
/// one that never repeats (an exact frame's time no held sample covers).
const SHOWN_SAMPLE: u64 = 7;
const NO_SAMPLE: u64 = 0;
const UNREPEATED: u64 = 8;

/// Empties each vector of `stack` into `spare`, which keeps their capacity for the next frame.
fn recycle<T>(stack: &mut Vec<Vec<T>>, spare: &mut Vec<Vec<T>>) {
    for mut list in stack.drain(..) {
        list.clear();
        spare.push(list);
    }
}

/// Gives a vector back to `spare`, cleared, to be taken again instead of made.
fn give<T>(spare: &mut Vec<Vec<T>>, mut list: Vec<T>) {
    list.clear();
    spare.push(list);
}

/// The sample covering `t` seconds, as `VideoStream.covering` in the player finds it.
fn covering(samples: &[VideoSample], t: f64) -> Option<&VideoSample> {
    samples.iter().find(|s| t >= s.start && t < s.end)
}

/// The sample a video shows at `t` seconds: the covering one, else the last starting at or
/// before `t`, else the first. The player's `VideoStream.sampleAt` picks the same, from the
/// same samples; keep the two in step.
fn sample_at(samples: &[VideoSample], t: f64) -> Option<&VideoSample> {
    covering(samples, t)
        .or_else(|| samples.iter().rev().find(|s| s.start <= t))
        .or_else(|| samples.first())
}

impl Player {
    /// Records the commands for one frame into `commands()`.
    ///
    /// `exact_media` asks the backend to have each video frame decoded before the
    /// draws that read it, as an export does; otherwise the last decoded frame
    /// stands in until the new one is ready.
    pub fn frame(
        &mut self,
        inputs: FrameInputs,
        colour: ColourSpace,
        present: Option<Present>,
        exact_media: bool,
    ) -> Result<(), u32> {
        let loaded = self.loaded.clone();
        self.words.clear();
        self.draws.clear();
        self.draw_ids.clear();
        self.data.truncate(self.data_base);
        self.frame_counter += 1;
        self.inputs = inputs;
        self.colour = colour;
        self.exact_media = exact_media;
        recycle(&mut self.scopes, &mut self.spare_scopes);
        recycle(&mut self.borrowed, &mut self.spare_ids);
        self.borrowed.push(self.spare_ids.pop().unwrap_or_default());
        self.iteration.iter_mut().for_each(|i| *i = None);
        for slot in self.active.iter_mut() {
            if let Some(items) = slot.take() {
                give(&mut self.spare_items, items);
            }
        }
        self.finals.iter_mut().for_each(|f| *f = None);
        self.record_smoothing(&loaded)?;

        if self.recreate {
            self.recreate_textures();
        }
        // Only the blocks whose bytes changed since the GPU was given them are written.
        for (index, info) in loaded.passes.iter().enumerate() {
            if !self.uniforms_stale[index] {
                continue;
            }
            self.uniforms_stale[index] = false;
            self.emit(
                WRITE_UNIFORMS,
                &[index as u32, info.uniform_at as u32, info.uniforms.size],
            );
        }
        // A frame that presents to a surface draws it directly when direct drawing is on.
        let direct_to = match present {
            Some(present) if self.direct && matches!(present.to, PresentTo::Surface(_)) => {
                Some(present)
            }
            _ => None,
        };
        self.direct_to = direct_to;
        // A direct frame that presents to nothing draws nothing into the target: nothing reads it.
        let idle = self.direct && present.is_none();
        self.ensure_target(direct_to.is_none() && !idle);
        // The target's content is drawn again unless the surface a direct frame presents to
        // already shows it: a direct frame's surface needs the draw, and so does a texture the
        // last direct draw left on the surface.
        let surface_held = direct_to.is_some_and(|present| present.held);
        if let Some(id) = self.target
            && !surface_held
            && (direct_to.is_some() || self.target_virtual)
        {
            self.reuse.forget_one(id);
        }
        self.state_advance(&loaded)?;
        self.run_nodes(&loaded, &loaded.plan.nodes)?;
        if let Some(ids) = self.borrowed.pop() {
            for &id in &ids {
                self.release(id);
            }
            give(&mut self.spare_ids, ids);
        }
        self.trim_pool();
        self.decide_draws(&loaded, !idle);

        let mut fields = std::mem::take(&mut self.scratch);
        let mut direct_drawn = false;
        for index in 0..self.draws.len() {
            let draw = self.draws[index];
            if !self.reuse.runs(index) {
                continue;
            }
            if COMPUTE && draw.op == COPY_BUFFER {
                self.emit_copy(draw.buffers.0);
                continue;
            }
            let targets = &self.draw_ids[draw.targets.0..draw.targets.1];
            // Nothing reads the target of an idle direct frame, so its draw is left out even when
            // every draw runs.
            if idle && self.target.is_some_and(|target| targets.contains(&target)) {
                continue;
            }
            let textures = &self.draw_ids[draw.textures.0..draw.textures.1];
            if let Some(present) = self.direct_to
                && let PresentTo::Surface(surface) = present.to
                && draw.direct
            {
                fields.clear();
                fields.extend_from_slice(&[
                    surface,
                    colour_code(present.colour),
                    u32::from(present.premultiply),
                    draw.program,
                    draw.dims.0,
                    draw.dims.1,
                    draw.frame_at as u32,
                    draw.values_at as u32,
                    textures.len() as u32,
                ]);
                fields.extend_from_slice(textures);
                self.emit(DRAW_SURFACE, &fields);
                self.target_virtual = true;
                direct_drawn = true;
                continue;
            }
            let writes_target = self.target.is_some_and(|target| targets.contains(&target));
            fields.clear();
            fields.extend_from_slice(&[
                draw.program,
                draw.dims.0,
                draw.dims.1,
                draw.frame_at as u32,
                draw.values_at as u32,
                targets.len() as u32,
                textures.len() as u32,
            ]);
            fields.extend_from_slice(targets);
            fields.extend_from_slice(textures);
            if COMPUTE {
                let end = draw.fills.1;
                for at in (draw.fills.0..end)
                    .step_by(2)
                    .take_while(|at| at + 2 <= end)
                {
                    let pair = [self.draw_ids[at], self.draw_ids[at + 1]];
                    self.emit(FILL_BUFFER, &pair);
                }
                let bound = draw.buffers.0..draw.buffers.1;
                if !bound.is_empty() {
                    let mut list = std::mem::take(&mut self.bind_scratch);
                    list.clear();
                    list.push(bound.len() as u32);
                    list.extend_from_slice(&self.draw_ids[bound]);
                    self.emit(BIND_BUFFERS, &list);
                    self.bind_scratch = list;
                }
            }
            self.emit(draw.op, &fields);
            if writes_target {
                self.target_virtual = false;
            }
            for mip in draw.mips.0..draw.mips.1 {
                let id = self.draw_ids[mip];
                self.emit(GENERATE_MIPS, &[id]);
            }
        }
        self.scratch = fields;

        if let Some(present) = present
            && !self.leaves_present_out(present)
        {
            // A direct frame's draw presents itself; one that isn't drawn has no target to show.
            match self.direct_to {
                None => self.emit_present(present),
                Some(_) => debug_assert!(direct_drawn, "a direct frame presents without drawing"),
            }
        }
        self.flush_frees();
        Ok(())
    }

    /// Whether a frame's present is left out: the surface already shows the frame, and no
    /// draw of the frame wrote the target. With `draw_all` the draws' reuse isn't decided,
    /// so it's always presented.
    /// Each tracker's smoothing for this frame, clamped to 0 to 1 (`Player::tracker_smoothing`).
    fn record_smoothing(&mut self, l: &Loaded) -> Result<(), u32> {
        for (at, tracker) in l.plan.trackers.iter().enumerate() {
            let value = self.arg_at(l, self.canvas, tracker.smoothing)?;
            self.smoothing[at] = value.clamp(0.0, 1.0);
        }
        Ok(())
    }

    fn leaves_present_out(&self, present: Present) -> bool {
        let PresentTo::Surface(_) = present.to else {
            return false;
        };
        present.held
            && !self.draw_all
            && self
                .target
                .is_some_and(|target| !self.reuse.rewritten(target))
    }

    /// Decides which of the recorded draws run.
    fn decide_draws(&mut self, l: &Loaded, keeps_target: bool) {
        if self.draw_all {
            self.reuse.forget();
            return;
        }
        let pairs = self.pairs.iter().flatten().flat_map(|p| p.textures);
        self.reuse.decide(
            &self.draws,
            &self.draw_ids,
            &self.data,
            &self.uniform_signatures,
            self.target
                .filter(|_| keeps_target)
                .into_iter()
                .chain(pairs),
        );
        // A top-level loop whose unchanged result was lost to what shares its textures gets its own.
        for node in &l.plan.nodes {
            let Node::Loop(lp) = node else { continue };
            let buffers = lp.buffers.iter().map(|b| b.buffer);
            let results = lp.items.iter().map(|i| i.texture).chain(buffers);
            let (mut unchanged, mut redrawn) = (true, false);
            for texture in results {
                let Some(id) = self.finals[texture as usize] else {
                    continue;
                };
                let signature = self.reuse.result(id);
                unchanged &= self.final_signatures[texture as usize] == signature;
                redrawn |= !self.reuse.held(id) && self.reuse.rewritten(id);
                self.final_signatures[texture as usize] = signature;
            }
            let redraws = &mut self.loop_redraws[lp.index as usize];
            *redraws = match (unchanged, *redraws) {
                (false, _) => 0,
                (true, OWN_POOL) => OWN_POOL,
                (true, n) if redrawn => n + 1,
                (true, _) => 0,
            };
        }
    }

    /// The commands of the copy recorded at `at` in `draw_ids`: its target and source
    /// (0 for none), then their sizes in bytes.
    fn emit_copy(&mut self, at: usize) {
        let [target, source, target_size, source_size] =
            std::array::from_fn(|k| self.draw_ids[at + k]);
        // What the source doesn't reach is 0.
        if source_size < target_size {
            self.emit(FILL_BUFFER, &[target, 0]);
        }
        if source != 0 {
            self.emit(COPY_BUFFER, &[source, target, source_size.min(target_size)]);
        }
    }

    /// After a lost context: every texture the player made is made again, uniform blocks are rewritten.
    /// The target is made again only if it was made; otherwise its content is drawn again when needed.
    fn recreate_textures(&mut self) {
        for id in 0..self.specs.len() {
            if let Some(spec) = self.specs[id] {
                if self.target == Some(id as u32) {
                    self.target_virtual = true;
                    if !self.target_made {
                        continue;
                    }
                }
                let copy = self.readback == Some(id as u32) || self.target == Some(id as u32);
                self.emit_create(id as u32, spec, copy);
            }
        }
        self.uniforms_stale
            .iter_mut()
            .for_each(|stale| *stale = true);
        self.recreate = false;
    }

    /// The linear texture the frame is drawn into: made for the canvas, remade when it changes
    /// size. It's made on the backend when `materialize` is set; otherwise only its id and spec
    /// are kept, for a direct frame's draw.
    fn ensure_target(&mut self, materialize: bool) {
        let dims = self.canvas;
        let kept = self.target.filter(|&id| self.dims_of(id) == Some(dims));
        let id = match kept {
            Some(id) => id,
            None => {
                self.drop_target();
                let spec = Spec {
                    width: dims.0,
                    height: dims.1,
                    format: self.target_format,
                    levels: 1,
                    storage: false,
                };
                let id = self.take_id(spec);
                self.reuse.made(id, spec);
                self.target = Some(id);
                self.target_made = false;
                id
            }
        };
        if materialize
            && !self.target_made
            && let Some(spec) = self.specs[id as usize]
        {
            self.emit_create(id, spec, true);
            self.target_made = true;
        }
    }

    fn emit_present(&mut self, present: Present) {
        let Some(source) = self.target else { return };
        let (kind, target) = match present.to {
            PresentTo::Surface(index) => (TARGET_SURFACE, index),
            PresentTo::Readback => {
                let dims = self.canvas;
                let fits = self.readback.and_then(|id| self.dims_of(id)) == Some(dims);
                if !fits {
                    if let Some(old) = self.readback.take() {
                        self.free_texture(old);
                    }
                    let spec = Spec {
                        width: dims.0,
                        height: dims.1,
                        format: READBACK,
                        levels: 1,
                        storage: false,
                    };
                    self.readback = Some(self.create_texture(spec, true));
                }
                (TARGET_TEXTURE, self.readback.unwrap_or(0))
            }
        };
        self.emit(
            PRESENT,
            &[
                source,
                target,
                kind,
                colour_code(present.colour),
                u32::from(present.premultiply),
            ],
        );
    }

    /// Makes the simulations' state textures for this frame, and steps each simulation.
    fn state_advance(&mut self, l: &Loaded) -> Result<(), u32> {
        let sims = self.steps.len();
        let mut fresh = std::mem::take(&mut self.fresh_scratch);
        fresh.clear();
        fresh.resize(sims, false);
        let mut used_sims = std::mem::take(&mut self.used_sims_scratch);
        used_sims.clear();
        used_sims.resize(sims, false);
        let mut used = std::mem::take(&mut self.used_scratch);
        used.clear();
        used.resize(self.pairs.len(), false);
        let mut order = std::mem::take(&mut self.order_scratch);
        order.clear();
        for index in 0..l.plan.resources.len() {
            let (texture, simulation, spec) = match &l.plan.resources[index] {
                Resource::State {
                    texture,
                    format,
                    size,
                    simulation,
                    ..
                } => {
                    let (width, height) = self.resolve_size(l, size)?;
                    let spec = Spec {
                        width,
                        height,
                        format: *format,
                        levels: 1,
                        storage: false,
                    };
                    (*texture as usize, *simulation, spec)
                }
                Resource::StateBuffer {
                    buffer,
                    stride,
                    length,
                    simulation,
                    ..
                } if COMPUTE => {
                    let spec = self.buffer_spec(l, *stride, *length)?;
                    (*buffer as usize, *simulation, spec)
                }
                _ => continue,
            };
            used[texture] = true;
            if !used_sims[simulation as usize] {
                used_sims[simulation as usize] = true;
                order.push(simulation);
            }
            let pair = self.pairs[texture];
            if let Some(pair) = pair
                && pair.simulation == simulation
                && self.specs[pair.textures[0] as usize] == Some(spec)
            {
                continue;
            }
            if let Some(pair) = pair {
                self.free_texture(pair.textures[0]);
                self.free_texture(pair.textures[1]);
            }
            let a = self.create_texture(spec, false);
            let b = self.create_texture(spec, false);
            self.pairs[texture] = Some(Pair {
                simulation,
                textures: [a, b],
                current: 0,
            });
            fresh[simulation as usize] = true;
        }
        for texture in 0..self.pairs.len() {
            if used[texture] {
                continue;
            }
            if let Some(pair) = self.pairs[texture].take() {
                self.free_texture(pair.textures[0]);
                self.free_texture(pair.textures[1]);
            }
        }
        for sim in 0..sims {
            if !used_sims[sim] {
                self.steps[sim] = None;
            }
        }
        self.steps_now.iter_mut().for_each(|s| *s = None);
        for &sim in &order {
            let index = sim as usize;
            let step = if fresh[index] {
                Step {
                    kind: StepKind::Start,
                    delta: 0.0,
                }
            } else {
                next_step(self.steps[index], self.inputs)
            };
            if step.kind == StepKind::Advance {
                for pair in self.pairs.iter_mut().flatten() {
                    if pair.simulation == sim {
                        pair.current = 1 - pair.current;
                    }
                }
            }
            self.steps[index] = Some(StepRecord {
                frame: self.inputs.frame,
                time: self.inputs.time,
                delta: step.delta,
            });
            self.steps_now[index] = Some(step);
        }
        self.fresh_scratch = fresh;
        self.used_sims_scratch = used_sims;
        self.used_scratch = used;
        self.order_scratch = order;
        Ok(())
    }

    fn run_nodes(&mut self, l: &Loaded, nodes: &[Node]) -> Result<(), u32> {
        for node in nodes {
            match node {
                Node::Loop(lp) => self.run_loop(l, lp)?,
                Node::Pass(pass) => self.run_pass(l, pass)?,
                Node::Copy(copy) if COMPUTE => self.run_copy(l, copy)?,
                Node::Copy(_) => return Err(ERR_INVALID),
            }
        }
        Ok(())
    }

    fn run_pass(&mut self, l: &Loaded, pass: &Pass) -> Result<(), u32> {
        let mut simulation_delta = 0.0;
        if let Some(stage) = pass.simulation {
            let step = self.steps_now[stage.simulation as usize];
            if stage.start && step.map(|s| s.kind) != Some(StepKind::Start) {
                return Ok(());
            }
            simulation_delta = step.map_or(0.0, |s| s.delta);
        }
        if pass.copy && self.alias && self.hand_over(l, pass) {
            return Ok(());
        }
        let info = l.passes.get(pass.index as usize).ok_or(ERR_INVALID)?;

        let dispatch = if COMPUTE { pass.dispatch } else { None };
        let targets_start = self.draw_ids.len();
        for &id in &pass.writes {
            let texture = self.written(l, id, dispatch.is_some())?;
            self.draw_ids.push(texture);
        }
        let targets = (targets_start, self.draw_ids.len());
        // A pass is sized by its first target, or a compute pass by its domain.
        let first = match dispatch.map(|d| (d.over, d.texels)) {
            // No texture bounds a size of its own: the dispatch's workgroups do.
            Some((DispatchOver::Size(size), texels)) => {
                let max = (max_domain(texels[0]), max_domain(texels[1]));
                self.resolve_size_within(l, &size, max)?
            }
            over => {
                let sized = targets.0
                    + match over {
                        Some((DispatchOver::Write(at), _)) => at as usize,
                        _ => 0,
                    };
                match sized < targets.1 {
                    true => self.dims_of(self.draw_ids[sized]).unwrap_or((0, 0)),
                    false => (0, 0),
                }
            }
        };

        let textures_start = self.draw_ids.len();
        let mut bound = 0;
        for binding in &pass.bindings {
            let id = match binding.source {
                Bound::Buffer { resource, fill } if COMPUTE => {
                    bound += 1;
                    self.buffer(l, resource as usize, fill.is_some())?
                }
                source => self.texture_of(l, source)?,
            };
            self.draw_ids.push(id);
        }
        // The buffers are the last bindings.
        let end = self.draw_ids.len();
        let textures = (textures_start, end - bound);
        let buffers = (end - bound, end);
        if COMPUTE {
            for (k, binding) in pass.bindings.iter().enumerate() {
                if let Bound::Buffer {
                    fill: Some(value), ..
                } = binding.source
                {
                    let id = self.draw_ids[textures_start + k];
                    self.draw_ids.extend([id, value]);
                }
            }
        }
        // A texture to clear is filled as a buffer is.
        if let Some(d) = dispatch {
            for (k, index) in (targets.0..targets.1).enumerate() {
                if d.clear.checked_shr(k as u32).unwrap_or(0) & 1 != 0 {
                    self.draw_ids.extend([self.draw_ids[index], 0]);
                }
            }
        }
        let fills = (end, self.draw_ids.len());
        let mips_start = self.draw_ids.len();
        for index in targets.0..targets.1 {
            let id = self.draw_ids[index];
            if self.specs[id as usize].is_some_and(|s| s.levels > 1) {
                self.draw_ids.push(id);
            }
        }
        let mips = (mips_start, self.draw_ids.len());

        let frame_at = self.alloc_block(pass.frame.size as usize);
        let slots = info.frame;
        let display_p3 = if self.colour == ColourSpace::DisplayP3 {
            1.0
        } else {
            0.0
        };
        let (time, delta, frame) = (self.inputs.time, self.inputs.delta, self.inputs.frame);
        let resolution = [f64::from(first.0), f64::from(first.1)];
        let writes: [(Option<usize>, &[f64]); 6] = [
            (slots.time, &[time]),
            (slots.delta, &[delta]),
            (slots.frame, &[frame]),
            (slots.resolution, &resolution),
            (slots.display_p3, &[display_p3]),
            (slots.simulation_delta, &[simulation_delta]),
        ];
        for (slot, value) in writes {
            if let Some(index) = slot {
                let field = &pass.frame.fields[index];
                store_components(
                    &mut self.data[frame_at..frame_at + pass.frame.size as usize],
                    field,
                    value,
                );
            }
        }
        for (binding, field) in info.levels.iter().enumerate() {
            let Some(index) = *field else { continue };
            let texture = self.draw_ids[textures.0 + binding];
            let levels = self.specs[texture as usize].map_or(1, |s| s.levels);
            let field = &pass.frame.fields[index];
            store_components(
                &mut self.data[frame_at..frame_at + pass.frame.size as usize],
                field,
                &[f64::from(levels)],
            );
        }

        let values_size = if info.refs.is_empty() {
            0
        } else {
            pass.values.size as usize
        };
        let values_at = if info.refs.is_empty() {
            0
        } else {
            let at = self.alloc_block(pass.values.size as usize);
            let schedule = Rc::clone(&info.schedule);
            self.eval_values(l, first, &schedule)?;
            let size = pass.values.size as usize;
            for (k, index) in info.value_fields.iter().enumerate() {
                let lanes = self.results[k];
                let field = &pass.values.fields[*index];
                store_components(&mut self.data[at..at + size], field, &lanes.v[..lanes.n]);
            }
            at
        };

        let (op, dims) = match dispatch {
            Some(d) => (DISPATCH, groups(first, d.texels)),
            None => (DRAW, first),
        };
        self.draws.push(DrawRec {
            op,
            program: pass.index,
            dims,
            frame_at,
            values_at,
            frame_size: pass.frame.size as usize,
            values_size,
            targets,
            textures,
            mips,
            buffers,
            fills,
            keep: pass.simulation.is_some_and(|s| s.start),
            direct: self.direct_to.is_some() && self.direct_pass == Some(pass.index),
        });
        Ok(())
    }

    /// Leaves out a pass that only copies one texture into a loop's item, the item taking that
    /// texture in its place. Two copies are left out when nothing is lost:
    /// - a loop's final into the loop's next item: the item takes the texture, which the iteration
    ///   held, and the texture it had goes back to the pool;
    /// - a texture another pass made, a loop's final or another loop's current item, into a loop's
    ///   first current item: the loop reads the texture where it is, never writes it, and takes another for its next item.
    ///
    /// Either way the two are made the same, so the pixels are. Returns whether it did; if not,
    /// the pass is drawn.
    fn hand_over(&mut self, l: &Loaded, pass: &Pass) -> bool {
        let ([target], [binding]) = (&pass.writes[..], &pass.bindings[..]) else {
            return false;
        };
        let Some(Resource::Loop {
            texture,
            read: written @ (LoopRead::Next | LoopRead::Current),
            loop_,
            ..
        }) = l.plan.resources.get(*target as usize)
        else {
            return false;
        };
        let Bound::Resource(source) = binding.source else {
            return false;
        };
        let source_is_final = match l.plan.resources.get(source as usize) {
            Some(Resource::Loop {
                read: LoopRead::Final,
                ..
            }) => true,
            Some(Resource::Transient { .. }) if *written == LoopRead::Current => false,
            // An enclosing loop's item, which the iteration running never writes.
            Some(Resource::Loop {
                read: LoopRead::Current,
                loop_: of,
                ..
            }) if *written == LoopRead::Current && of != loop_ => false,
            _ => return false,
        };
        let Some(given) = self
            .texture_of(l, binding.source)
            .ok()
            .filter(|&id| id != 0)
        else {
            return false;
        };
        let Some(items) = self.active.get(*loop_ as usize).and_then(Option::as_ref) else {
            return false;
        };
        let Some(k) = items.iter().position(|it| it.texture == *texture) else {
            return false;
        };
        let run = items[k];
        let slot = if *written == LoopRead::Next {
            run.next
        } else {
            run.current
        };
        let lent = if *written == LoopRead::Next {
            run.next_lent
        } else {
            run.current_lent
        };
        let Some(slot) = slot.filter(|_| !lent) else {
            return false;
        };
        let (Some(a), Some(b)) = (self.specs[given as usize], self.specs[slot as usize]) else {
            return false;
        };
        if a != b || given == slot || Some(given) == run.current || Some(given) == run.next {
            return false;
        }
        if *written == LoopRead::Next {
            // Held by the iteration it was made in; the item takes it from there.
            let Some(held) = self.borrowed.last_mut() else {
                return false;
            };
            let Some(at) = held.iter().position(|&id| id == given) else {
                return false;
            };
            if !source_is_final {
                return false;
            }
            held.remove(at);
            if let Some(items) = self.active[*loop_ as usize].as_mut() {
                items[k].next = Some(given);
                items[k].next_lent = false;
            }
        } else if let Some(items) = self.active[*loop_ as usize].as_mut() {
            items[k].current = Some(given);
            items[k].current_lent = true;
        }
        self.release(slot);
        true
    }

    /// Records a buffer item's copy, to run in its place among the draws.
    fn run_copy(&mut self, l: &Loaded, copy: &BufferCopy) -> Result<(), u32> {
        if let Some(stage) = copy.simulation
            && stage.start
            && self.steps_now[stage.simulation as usize].map(|s| s.kind) != Some(StepKind::Start)
        {
            return Ok(());
        }
        let mut source = copy.source;
        if let Some((previous, skip)) = copy.keep
            && self.arg_at(l, self.canvas, skip)? != 0.0
        {
            source = Some(previous);
        }
        let target = self.buffer(l, copy.target as usize, true)?;
        let source = match source {
            Some(index) => self.buffer(l, index as usize, false)?,
            None => 0,
        };
        let bytes = |id: u32| match id {
            0 => 0,
            _ => self.specs[id as usize].map_or(0, |s| s.width),
        };
        let at = self.draw_ids.len();
        let ids = [target, source, bytes(target), bytes(source)];
        self.draw_ids.extend(ids);
        self.draws.push(DrawRec {
            op: COPY_BUFFER,
            program: 0,
            dims: (0, 0),
            frame_at: 0,
            values_at: 0,
            targets: (at, at),
            textures: (at, at),
            mips: (at, at),
            buffers: (at, at + ids.len()),
            fills: (at, at),
            frame_size: 0,
            values_size: 0,
            keep: copy.simulation.is_some_and(|s| s.start),
            direct: false,
        });
        Ok(())
    }

    /// The elements a buffer of `stride` bytes each has when `length` asks for them.
    fn elements(&mut self, l: &Loaded, stride: u32, length: Arg) -> Result<u32, u32> {
        let value = self.arg_at(l, self.canvas, length)?;
        Ok(pixels(value, MAX_BUFFER_BYTES / stride))
    }

    fn buffer_spec(&mut self, l: &Loaded, stride: u32, length: Arg) -> Result<Spec, u32> {
        Ok(Spec::buffer(self.elements(l, stride, length)? * stride))
    }

    /// Reserves a zeroed block of a frame or frame value at the end of the frame's data, starting on
    /// the device's block alignment; returns where it starts.
    fn alloc_block(&mut self, size: usize) -> usize {
        self.alloc(size, self.block_alignment)
    }

    /// Reserves `size` zeroed bytes at the end of the frame's data, starting on `alignment`; returns where they start.
    fn alloc(&mut self, size: usize, alignment: usize) -> usize {
        let at = align_to(self.data.len(), alignment);
        self.data.resize(at + size, 0);
        at
    }

    /// A buffer resource's buffer, kept or pooled as a pass's own texture is.
    fn buffer(&mut self, l: &Loaded, index: usize, writing: bool) -> Result<u32, u32> {
        if let Some(id) = self.scoped(index, writing) {
            return Ok(id);
        }
        let stride = match l.plan.resources.get(index) {
            Some(Resource::Buffer { stride, .. }) => stride,
            Some(Resource::Tracked { .. }) if COMPUTE => &TRACKED_STRIDE,
            Some(Resource::StateBuffer { buffer, read, .. }) if COMPUTE => {
                return self.state_texture(*buffer, *read).ok_or(ERR_INVALID);
            }
            Some(Resource::LoopBuffer { .. }) if COMPUTE => {
                return self.loop_texture(l, index).ok_or(ERR_INVALID);
            }
            _ => return Err(ERR_INVALID),
        };
        let length = self.size_of(l, index)?.map_or(1, |(length, _)| length);
        let spec = Spec::buffer(length * stride);
        let id = self.keep(index, spec, writing);
        if COMPUTE && matches!(l.plan.resources.get(index), Some(Resource::Tracked { .. })) {
            self.tracked_write(l, index, id);
        }
        Ok(id)
    }

    /// Writes the points of a tracked set into its buffer once a frame: position, depth and
    /// confidence of each point the host says is seen, zeros for the others and for a set the
    /// host gave nothing of.
    fn tracked_write(&mut self, l: &Loaded, index: usize, buffer: u32) {
        if self.media_stamp[index] == self.frame_counter {
            return;
        }
        self.media_stamp[index] = self.frame_counter;
        let Resource::Tracked {
            tracker,
            person,
            set,
            length,
            ..
        } = &l.plan.resources[index]
        else {
            return;
        };
        let length = *length as usize;
        let bytes = length * TRACKED_STRIDE as usize;
        let mut points = vec![0u8; bytes];
        if let Some(given) = self.tracked_set(*tracker, *person, *set as usize) {
            let stride = frame_ir::tracking::STRIDE;
            for (point, numbers) in given.chunks_exact(stride).take(length).enumerate() {
                if numbers[4] == 0.0 {
                    continue;
                }
                for (k, value) in numbers[..frame_ir::tracking::BUFFER_STRIDE]
                    .iter()
                    .enumerate()
                {
                    let place = (point * frame_ir::tracking::BUFFER_STRIDE + k) * 4;
                    points[place..place + 4].copy_from_slice(&value.to_le_bytes());
                }
            }
        }
        let at = self.alloc(bytes, 16);
        self.data[at..at + bytes].copy_from_slice(&points);
        let signature = mix_bytes(5, &self.data[at..at + bytes]);
        self.reuse.given(buffer, signature);
        self.emit(WRITE_BUFFER, &[buffer, at as u32, bytes as u32]);
    }

    /// What resource `index` already has in the loop iterations being run: a
    /// write only looks in the innermost.
    fn scoped(&self, index: usize, writing: bool) -> Option<u32> {
        let found = |scope: &Vec<(u32, u32)>| {
            scope
                .iter()
                .find(|(r, _)| *r as usize == index)
                .map(|&(_, id)| id)
        };
        if writing {
            self.scopes.last().and_then(found)
        } else {
            self.scopes.iter().rev().find_map(found)
        }
    }

    /// Makes resource `index`'s own: borrowed for the iteration when it's
    /// written inside a loop, else kept between frames.
    fn keep(&mut self, index: usize, spec: Spec, writing: bool) -> u32 {
        if !writing || self.scopes.is_empty() {
            return self.persistent(index, spec);
        }
        let id = self.borrow(spec);
        if let Some(scope) = self.scopes.last_mut() {
            scope.push((index as u32, id));
        }
        id
    }

    fn texture_of(&mut self, l: &Loaded, source: Bound) -> Result<u32, u32> {
        Ok(match source {
            Bound::Resource(index) => match l.plan.resources.get(index as usize) {
                Some(Resource::Transient { .. }) => self.transient(l, index as usize, None)?,
                Some(Resource::Media { .. }) => self.media_request(l, index as usize)?,
                Some(Resource::Array { .. }) => self.array_write(l, index as usize)?,
                Some(Resource::Loop { .. }) => self.loop_texture(l, index as usize).unwrap_or(0),
                Some(_) => 0,
                None => return Err(ERR_INVALID),
            },
            Bound::State { texture, read } => self.state_texture(texture, read).unwrap_or(0),
            Bound::Empty => 0,
            Bound::Buffer { .. } => return Err(ERR_INVALID),
        })
    }

    /// The texture a pass writes to: the frame's target, a state texture, a loop item or a pass's own.
    fn written(&mut self, l: &Loaded, id: u32, storage: bool) -> Result<u32, u32> {
        if id == TARGET {
            return self.target.ok_or(ERR_INVALID);
        }
        match l.plan.resources.get(id as usize) {
            Some(Resource::State { texture, read, .. }) => {
                Ok(self.state_texture(*texture, *read).unwrap_or(0))
            }
            Some(Resource::Loop { .. }) => self.loop_texture(l, id as usize).ok_or(ERR_INVALID),
            Some(_) => self.transient(l, id as usize, Some(storage)),
            None => Err(ERR_INVALID),
        }
    }

    /// A pass's own texture: a scope's for a write inside a loop, else one kept between frames.
    /// `writing` gives whether it's written, and as a storage texture when `Some(true)`.
    fn transient(&mut self, l: &Loaded, index: usize, writing: Option<bool>) -> Result<u32, u32> {
        let storage = writing == Some(true);
        let writing = writing.is_some();
        if let Some(id) = self.scoped(index, writing) {
            return Ok(id);
        }
        let (format, mips) = match &l.plan.resources[index] {
            Resource::Transient { format, mips, .. } => (*format, *mips),
            _ => (LINEAR, false),
        };
        let dims = self.size_of(l, index)?.unwrap_or(self.canvas);
        let levels = if mips { mip_levels(dims) } else { 1 };
        let spec = Spec {
            width: dims.0,
            height: dims.1,
            format,
            levels,
            storage,
        };
        Ok(self.keep(index, spec, writing))
    }

    /// A pass's texture or buffer kept between frames while its size, format and levels stay the same. A
    /// storage texture also serves the reads of its resource, which don't ask for storage.
    fn persistent(&mut self, index: usize, spec: Spec) -> u32 {
        if let Some(id) = self.transients[index] {
            let fits = self.specs[id as usize].is_some_and(|kept| {
                kept.width == spec.width
                    && kept.height == spec.height
                    && kept.format == spec.format
                    && kept.levels == spec.levels
                    && (kept.storage || !spec.storage)
            });
            if fits {
                return id;
            }
            self.free_texture(id);
        }
        let id = self.create_texture(spec, false);
        self.transients[index] = Some(id);
        id
    }

    /// A pooled texture for the iteration being run, given back when it ends.
    fn borrow(&mut self, spec: Spec) -> u32 {
        let id = self.acquire(spec, 0);
        if let Some(borrowed) = self.borrowed.last_mut() {
            borrowed.push(id);
        }
        id
    }

    /// The size a resource's texture has now, if it has one; a loop item with no texture yet has the canvas's.
    pub(crate) fn size_of(&mut self, l: &Loaded, index: usize) -> Result<Option<Dims>, u32> {
        match &l.plan.resources[index] {
            Resource::Transient { size, .. } | Resource::State { size, .. } => {
                if self.resolving[index] {
                    return Ok(Some(self.canvas));
                }
                self.resolving[index] = true;
                let resolved = self.resolve_size(l, size);
                self.resolving[index] = false;
                resolved.map(Some)
            }
            Resource::Media { asset, .. } => {
                let info = self.media.get(*asset as usize).ok_or(ERR_INVALID)?;
                Ok(Some((info.width, info.height)))
            }
            Resource::Array { length, .. } => Ok(Some((*length, 1))),
            Resource::Loop { read, .. } => match self.loop_texture(l, index) {
                Some(id) => Ok(self.dims_of(id)),
                None if *read != LoopRead::Final => Ok(Some(self.canvas)),
                None => Ok(None),
            },
            Resource::Empty { .. } => Ok(None),
            Resource::Tracked { length, .. } if COMPUTE => Ok(Some((*length, 1))),
            Resource::Buffer { stride, length, .. } if COMPUTE => {
                if self.resolving[index] {
                    return Ok(Some((1, 1)));
                }
                self.resolving[index] = true;
                let elements = self.elements(l, *stride, *length);
                self.resolving[index] = false;
                Ok(Some((elements?, 1)))
            }
            Resource::StateBuffer { stride, length, .. } if COMPUTE => {
                if self.resolving[index] {
                    return Ok(Some((1, 1)));
                }
                self.resolving[index] = true;
                let elements = self.elements(l, *stride, *length);
                self.resolving[index] = false;
                Ok(Some((elements?, 1)))
            }
            Resource::LoopBuffer { stride, .. } if COMPUTE => {
                let bytes = self.loop_texture(l, index).and_then(|id| self.dims_of(id));
                Ok(Some((bytes.map_or(1, |(bytes, _)| bytes / stride), 1)))
            }
            Resource::Buffer { .. }
            | Resource::Tracked { .. }
            | Resource::StateBuffer { .. }
            | Resource::LoopBuffer { .. } => Ok(None),
        }
    }

    /// The texture of a loop item, as its read says, while the loop runs or once it has ended.
    fn loop_texture(&self, l: &Loaded, index: usize) -> Option<u32> {
        let (texture, read, loop_) = match &l.plan.resources[index] {
            Resource::Loop {
                texture,
                read,
                loop_,
                ..
            } => (texture, read, loop_),
            Resource::LoopBuffer {
                buffer,
                read,
                loop_,
                ..
            } if COMPUTE => (buffer, read, loop_),
            _ => return None,
        };
        match read {
            LoopRead::Final => self.finals.get(*texture as usize).copied().flatten(),
            _ => {
                let items = self.active.get(*loop_ as usize)?.as_ref()?;
                let item = items.iter().find(|it| it.texture == *texture)?;
                match read {
                    LoopRead::Current => item.current,
                    _ => item.next,
                }
            }
        }
    }

    /// The texture of a block array, written this frame from the values the host gave it.
    fn array_write(&mut self, l: &Loaded, index: usize) -> Result<u32, u32> {
        let texture = l.media_texture[index];
        if self.media_stamp[index] == self.frame_counter {
            return Ok(texture);
        }
        self.media_stamp[index] = self.frame_counter;
        let Resource::Array { length, .. } = &l.plan.resources[index] else {
            return Err(ERR_INVALID);
        };
        let slot = l
            .array_resources
            .iter()
            .position(|&r| r == index)
            .ok_or(ERR_INVALID)?;
        let length = *length as usize;
        let at = self.alloc(length * 4, 16);
        let values = self.arrays.get(slot);
        for (i, bytes) in self.data[at..at + length * 4]
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .enumerate()
        {
            let value = values.and_then(|v| v.get(i)).copied().unwrap_or(0.0);
            bytes.copy_from_slice(&value.to_le_bytes());
        }
        let signature = mix_bytes(4, &self.data[at..at + length * 4]);
        self.reuse.given(texture, signature);
        self.emit(
            WRITE_ARRAY,
            &[texture, length as u32, at as u32, length as u32 * 4],
        );
        Ok(texture)
    }

    /// The texture a media resource is read from this frame, after asking the backend for its frame.
    fn media_request(&mut self, l: &Loaded, index: usize) -> Result<u32, u32> {
        let texture = l.media_texture[index];
        let Resource::Media {
            asset,
            playback,
            time,
            ..
        } = &l.plan.resources[index]
        else {
            return Err(ERR_INVALID);
        };
        if self.media_stamp[index] == self.frame_counter {
            return Ok(texture);
        }
        self.media_stamp[index] = self.frame_counter;
        let mut flags = if self.exact_media { MEDIA_WAIT } else { 0 };
        let mut seconds = f32::NAN;
        if let Some(playback) = playback {
            flags |= MEDIA_VIDEO;
            let project_time = match time {
                None => self.inputs.time,
                Some(arg) => self.arg_at(l, self.canvas, *arg)?,
            };
            let duration = self.media.get(*asset as usize).map_or(0.0, |m| m.duration);
            if let Some(t) = video_time(*playback, project_time, duration) {
                seconds = t as f32;
            }
        }
        let signed = match self
            .media_samples
            .get(*asset as usize)
            .and_then(Option::as_deref)
        {
            Some(samples) if flags & MEDIA_VIDEO != 0 => {
                self.sample_signature(samples, seconds, flags)
            }
            _ => {
                let version = self
                    .media_versions
                    .get(*asset as usize)
                    .copied()
                    .unwrap_or(0);
                let shown = u64::from(seconds.to_bits()) << 32 | u64::from(flags & MEDIA_VIDEO);
                let source = u64::from(*asset) << 32 | u64::from(version);
                mix(mix(5, source), shown)
            }
        };
        self.reuse.given(texture, signed);
        self.emit(REQUEST_MEDIA, &[texture, *asset, flags, seconds.to_bits()]);
        Ok(texture)
    }

    /// The signature of the frame a video texture shows at `seconds`, given the samples the host
    /// holds: that of the sample shown, so it's drawn again only when the shown sample changes.
    fn sample_signature(&self, samples: &[VideoSample], seconds: f32, flags: u32) -> u64 {
        if seconds.is_nan() {
            return mix(SHOWN_SAMPLE, NO_SAMPLE);
        }
        let t = f64::from(seconds);
        if flags & MEDIA_WAIT != 0 && covering(samples, t).is_none() {
            // Exact mode decodes the sample after this signature is taken, so whatever it
            // shows can't be known yet: the frame is drawn again.
            return mix(UNREPEATED, self.frame_counter);
        }
        let id = sample_at(samples, t).map_or(NO_SAMPLE, |sample| sample.id);
        mix(SHOWN_SAMPLE, id)
    }

    /// Records the draws of the loop's start, then each iteration's body and next passes, swapping the items after each.
    fn run_loop(&mut self, l: &Loaded, lp: &Loop) -> Result<(), u32> {
        let li = lp.index as usize;
        if self.active.get(li).ok_or(ERR_INVALID)?.is_some() {
            return Err(ERR_RECURSIVE_LOOP);
        }
        let count = iterations(self.arg_at(l, self.canvas, lp.iterations)?, lp.max);
        // Empty without compute, so those builds carry none of a buffer item's code.
        let buffers = if COMPUTE { &lp.buffers[..] } else { &[] };
        let count_of_pairs = lp.items.len() + buffers.len();
        let pairs = lp
            .items
            .iter()
            .map(|item| item.texture)
            .chain(buffers.iter().map(|b| b.buffer));
        let mut items = self.spare_items.pop().unwrap_or_default();
        items.extend(pairs.map(|texture| ItemRun {
            texture,
            current: None,
            next: None,
            current_lent: false,
            next_lent: false,
        }));
        self.active[li] = Some(items);
        for k in 0..count_of_pairs {
            self.iteration[li] = Some(0.0);
            let spec = self.loop_spec(l, lp, k);
            self.iteration[li] = None;
            let id = self.acquire(spec?, self.pool(li));
            if let Some(items) = self.active[li].as_mut() {
                items[k].current = Some(id);
            }
        }
        self.run_nodes(l, &lp.start)?;
        for iteration in 0..count {
            self.iterate(l, lp, li, iteration)?;
        }
        let items = self.active[li].take().unwrap_or_default();
        for item in &items {
            if let Some(next) = item.next
                && !item.next_lent
            {
                self.release(next);
            }
            if let Some(current) = item.current {
                self.finals[item.texture as usize] = Some(current);
                if !item.current_lent
                    && let Some(borrowed) = self.borrowed.last_mut()
                {
                    borrowed.push(current);
                }
            }
        }
        give(&mut self.spare_items, items);
        Ok(())
    }

    /// The pool loop `li`'s items are acquired from.
    fn pool(&self, li: usize) -> u32 {
        match self.loop_redraws[li] {
            OWN_POOL => li as u32 + 1,
            _ => 0,
        }
    }

    /// What the pair of a loop's item `k` is made of now, its buffers after its textures.
    fn loop_spec(&mut self, l: &Loaded, lp: &Loop, k: usize) -> Result<Spec, u32> {
        let item = lp.items.get(k);
        if !COMPUTE || item.is_some() {
            let item = item.ok_or(ERR_INVALID)?;
            let (width, height) = self.resolve_size(l, &item.size)?;
            return Ok(Spec {
                width,
                height,
                format: item.format,
                levels: 1,
                storage: item.storage,
            });
        }
        let buffer = lp.buffers.get(k - lp.items.len()).ok_or(ERR_INVALID)?;
        self.buffer_spec(l, buffer.stride, buffer.length)
    }

    fn iterate(&mut self, l: &Loaded, lp: &Loop, li: usize, iteration: u32) -> Result<(), u32> {
        self.iteration[li] = Some(f64::from(iteration));
        self.scopes
            .push(self.spare_scopes.pop().unwrap_or_default());
        self.borrowed.push(self.spare_ids.pop().unwrap_or_default());
        for k in 0..lp.items.len() + if COMPUTE { lp.buffers.len() } else { 0 } {
            let spec = self.loop_spec(l, lp, k)?;
            let (next, lent) = self.active[li]
                .as_ref()
                .map_or((None, false), |items| (items[k].next, items[k].next_lent));
            if let Some(next) = next {
                if !lent && self.specs[next as usize] == Some(spec) {
                    continue;
                }
                if !lent {
                    self.release(next);
                }
            }
            let id = self.acquire(spec, self.pool(li));
            if let Some(items) = self.active[li].as_mut() {
                items[k].next = Some(id);
                items[k].next_lent = false;
            }
        }
        self.run_nodes(l, &lp.body)?;
        self.run_nodes(l, &lp.next)?;
        if let Some(items) = self.active[li].as_mut() {
            for item in items.iter_mut() {
                std::mem::swap(&mut item.current, &mut item.next);
                std::mem::swap(&mut item.current_lent, &mut item.next_lent);
            }
        }
        if let Some(scope) = self.scopes.pop() {
            give(&mut self.spare_scopes, scope);
        }
        if let Some(ids) = self.borrowed.pop() {
            for &id in &ids {
                self.release(id);
            }
            give(&mut self.spare_ids, ids);
        }
        self.iteration[li] = None;
        Ok(())
    }
}

/// A colour space as its code in `COLOUR_SPACES`.
fn colour_code(colour: ColourSpace) -> u32 {
    match colour {
        ColourSpace::Srgb => COLOUR_SRGB,
        ColourSpace::DisplayP3 => COLOUR_DISPLAY_P3,
    }
}

/// The workgroups covering `size` texels, `texels` per workgroup.
fn groups(size: Dims, texels: [u32; 2]) -> Dims {
    (
        size.0.div_ceil(texels[0].max(1)),
        size.1.div_ceil(texels[1].max(1)),
    )
}

/// How a state's simulation goes on from its last step to this frame.
fn next_step(last: Option<StepRecord>, inputs: FrameInputs) -> Step {
    match last {
        None => Step {
            kind: StepKind::Start,
            delta: 0.0,
        },
        Some(_) if inputs.frame == 0.0 => Step {
            kind: StepKind::Start,
            delta: 0.0,
        },
        Some(last) if inputs.frame < last.frame => Step {
            kind: StepKind::Start,
            delta: 0.0,
        },
        Some(last) if inputs.frame == last.frame => Step {
            kind: StepKind::Repeat,
            delta: last.delta,
        },
        Some(last) => Step {
            kind: StepKind::Advance,
            delta: (inputs.time - last.time).max(0.0),
        },
    }
}

/// An iteration count as a loop runs it: whole, and between none and `max`.
fn iterations(value: f64, max: u32) -> u32 {
    if !value.is_finite() {
        return 0;
    }
    value.trunc().max(0.0).min(f64::from(max)) as u32
}

/// The time in a video of the project time `time`: `None` when it isn't shown.
pub(crate) fn video_time(playback: player_plan::Playback, time: f64, duration: f64) -> Option<f64> {
    const TOLERANCE: f64 = 0.001;
    if time < playback.start - TOLERANCE {
        return None;
    }
    let t = (time - playback.start) * playback.speed + TOLERANCE;
    if duration <= 0.0 {
        return Some(0.0);
    }
    if t >= 0.0 && t < duration {
        return Some(t);
    }
    match playback.end {
        VideoEnd::Loop => Some(((t % duration) + duration) % duration),
        // Not `t.clamp`: its panic message formats the bounds as floats, which links the float formatter into the player.
        VideoEnd::Hold => Some(if t < 0.0 {
            0.0
        } else if t > duration {
            duration
        } else {
            t
        }),
        VideoEnd::Transparent => None,
    }
}
