//! Buffer items of Simulation and Repeat Passes zones.

use super::buffers::{validated, value};
use crate::codegen::{PlanNode, RenderPlan, ResourceDecl, plan_key, to_player_plan};
use crate::graph::{Command, Connection, Point};
use crate::testing::TestGraph;
use crate::types::{BufferElement, BufferMode, HandleType, InputValue, WgslType};
use crate::zones::{ITERATION_HANDLE, ITERATIONS_HANDLE, NEW_ITEM_HANDLE, SKIP_HANDLE, ZoneKind};

const U32: WgslType = WgslType::Buffer(BufferElement::U32);

/// A compute zone writing one `u32` buffer of `length` elements, one invocation each.
struct Compute {
    input: String,
    output: String,
    item: String,
}

impl Compute {
    fn new(g: &mut TestGraph, length: u32, mode: BufferMode) -> Self {
        let input = g
            .model
            .create_zone(ZoneKind::Compute, Point::default())
            .expect("a compute zone");
        let output = g.model.zone_nodes(&input).expect("paired").output.id;
        let item = g.model.zone_items_of(&input)[0].id.clone();
        g.model
            .set_zone_item_type(&input, &item, HandleType::Fixed(U32));
        g.model.set_zone_item_mode(&input, &item, mode);
        g.set(
            &output,
            "domain_size",
            InputValue::vector(&[f64::from(length), 1.0]),
        );
        g.set(&output, &format!("length:{item}"), f64::from(length));
        Self {
            input,
            output,
            item,
        }
    }

    /// The invocation's `x`, its element here.
    fn x(&self, g: &mut TestGraph) -> (String, &'static str) {
        let split = g.add("separate-vector");
        g.link((&self.input, "texel"), (&split, "v"));
        let whole = g.add("to-uint");
        g.link((&split, "x"), (&whole, "e"));
        (whole, "result")
    }

    fn write(&self, g: &mut TestGraph, value: (&str, &str), index: (&str, &str)) {
        g.link(value, (&self.output, &self.item));
        g.link(index, (&self.output, &format!("index:{}", self.item)));
    }
}

/// A state zone with one `u32` buffer item.
struct State {
    input: String,
    output: String,
    item: String,
}

impl State {
    fn new(g: &mut TestGraph, kind: ZoneKind, length: u32) -> Self {
        let input = g
            .model
            .create_zone(kind, Point::default())
            .expect("a state zone");
        let output = g.model.zone_nodes(&input).expect("paired").output.id;
        let item = g.model.zone_items_of(&input)[0].id.clone();
        g.model
            .set_zone_item_type(&input, &item, HandleType::Fixed(U32));
        let zone = Self {
            input,
            output,
            item,
        };
        zone.length(g, length);
        zone
    }

    /// The node holding the zone's sizes and lengths.
    fn sized<'a>(&'a self, g: &TestGraph) -> &'a str {
        match g.model.zone_nodes(&self.input).expect("paired").kind {
            ZoneKind::Simulation => &self.input,
            _ => &self.output,
        }
    }

    fn length(&self, g: &mut TestGraph, length: u32) {
        let node = self.sized(g).to_owned();
        g.set(&node, &format!("length:{}", self.item), f64::from(length));
    }

    /// The item's element at `index` after the zone.
    fn element(&self, g: &mut TestGraph, read: &str, index: u32) -> f64 {
        g.set(read, "index", f64::from(index));
        g.eval(read, "value")[0]
    }

    /// A Read Buffer of the item after the zone, drawn by the frame.
    fn shown(&self, g: &mut TestGraph) -> String {
        let read = g.add("read-buffer");
        g.link((&self.output, &self.item), (&read, "buffer"));
        let out = g.output();
        g.link((&read, "value"), (&out, "color"));
        read
    }
}

/// Where each element starts at its index plus one.
fn counted(g: &mut TestGraph, length: u32) -> Compute {
    let zone = Compute::new(g, length, BufferMode::Write);
    let (x, x_out) = zone.x(g);
    let one = value(g, WgslType::U32, 1.0);
    let sum = g.add("add");
    g.link((&x, x_out), (&sum, "operands"));
    g.link((&one, "value"), (&sum, "operands"));
    zone.write(g, (&sum, "result"), (&x, x_out));
    zone
}

/// A Repeat Passes zone summing what it starts with: each iteration adds the
/// element `2^iteration` behind.
fn prefix_sum(length: u32) -> (TestGraph, State, String) {
    let mut g = TestGraph::new();
    let initial = counted(&mut g, length);
    let state = State::new(&mut g, ZoneKind::Passes, length);
    g.link(
        (&initial.output, &initial.item),
        (&state.input, &state.item),
    );
    let step = Compute::new(&mut g, length, BufferMode::Write);
    g.link((&state.input, &state.item), (&step.input, "from"));
    g.link((&step.output, &step.item), (&state.output, &state.item));
    let (x, x_out) = step.x(&mut g);
    let float = g.add("to-float");
    g.link((&state.input, ITERATION_HANDLE), (&float, "e"));
    let two = value(&mut g, WgslType::F32, 2.0);
    let pow = g.add("pow");
    g.link((&two, "value"), (&pow, "e1"));
    g.link((&float, "result"), (&pow, "e2"));
    let round = g.add("round");
    g.link((&pow, "result"), (&round, "e"));
    let behind = g.add("to-uint");
    g.link((&round, "result"), (&behind, "e"));

    let own = g.add("read-buffer");
    g.link((&state.input, &state.item), (&own, "buffer"));
    g.link((&x, x_out), (&own, "index"));
    let index = g.add("sub");
    g.link((&x, x_out), (&index, "a"));
    g.link((&behind, "result"), (&index, "b"));
    let other = g.add("read-buffer");
    g.link((&state.input, &state.item), (&other, "buffer"));
    g.link((&index, "result"), (&other, "index"));
    let first = g.add("compare");
    g.link((&x, x_out), (&first, "a"));
    g.link((&behind, "result"), (&first, "b"));
    let zero = value(&mut g, WgslType::U32, 0.0);
    let added = g.add("switch");
    g.link((&first, "result"), (&added, "condition"));
    g.link((&other, "value"), (&added, "false"));
    g.link((&zero, "value"), (&added, "true"));
    let sum = g.add("add");
    g.link((&own, "value"), (&sum, "operands"));
    g.link((&added, "result"), (&sum, "operands"));
    step.write(&mut g, (&sum, "result"), (&x, x_out));
    let read = state.shown(&mut g);
    (g, state, read)
}

fn loop_of(plan: &RenderPlan) -> &crate::codegen::LoopDecl {
    plan.passes
        .iter()
        .find_map(|node| match node {
            PlanNode::Loop(decl) => Some(decl),
            _ => None,
        })
        .expect("a loop")
}

fn copies(nodes: &[PlanNode]) -> usize {
    nodes
        .iter()
        .filter(|node| matches!(node, PlanNode::Copy(_)))
        .count()
}

#[test]
fn a_prefix_sum_over_passes_is_exact_for_any_length() {
    let length = 100;
    let (mut g, state, read) = prefix_sum(length);
    // 0 to 3 iterations, then enough of them to sum everything.
    for iterations in [0, 1, 2, 3, 7] {
        g.set(&state.input, ITERATIONS_HANDLE, f64::from(iterations));
        let reach = 1_u32 << iterations;
        for i in [0_u32, 1, 2, 5, 8, 63, 64, 99] {
            let expected: u32 = (i.saturating_sub(reach - 1)..=i).map(|j| j + 1).sum();
            assert_eq!(
                state.element(&mut g, &read, i),
                f64::from(expected),
                "{iterations} iterations, element {i}"
            );
        }
    }
}

#[test]
fn a_loop_copies_its_buffers_in_and_from_step_to_step() {
    let (mut g, state, _) = prefix_sum(100);
    g.set(&state.input, ITERATIONS_HANDLE, 7.0);
    let plan = g.program().plan;
    validated(&plan);
    let decl = loop_of(&plan);
    assert_eq!(decl.buffers.len(), 1);
    assert_eq!(copies(&decl.start), 1);
    assert_eq!(copies(&decl.next), 1);
    assert_eq!(
        plan.resources
            .iter()
            .filter(|r| matches!(r, ResourceDecl::LoopBuffer { .. }))
            .count(),
        3,
        "current, next and final: {:?}",
        plan.resources
    );
    to_player_plan(&plan).expect("the plan is readable");
}

#[test]
fn a_new_length_of_a_state_buffer_keeps_the_programs() {
    let (mut g, state, _) = prefix_sum(100);
    let first = g.program().plan;
    state.length(&mut g, 4000);
    let second = g.program().plan;
    assert_eq!(plan_key(&first), plan_key(&second));
}

/// A histogram of `x % 4` over 100 invocations, added to what each iteration holds.
#[test]
fn passes_accumulate_a_histogram_made_outside_them() {
    let mut g = TestGraph::new();
    let hist = Compute::new(&mut g, 4, BufferMode::Add);
    g.set(
        &hist.output,
        "domain_size",
        InputValue::vector(&[10.0, 10.0]),
    );
    let (x, x_out) = hist.x(&mut g);
    let four = value(&mut g, WgslType::U32, 4.0);
    let bin = g.add("mod");
    g.link((&x, x_out), (&bin, "a"));
    g.link((&four, "value"), (&bin, "b"));
    let one = value(&mut g, WgslType::U32, 1.0);
    hist.write(&mut g, (&one, "value"), (&bin, "result"));

    let state = State::new(&mut g, ZoneKind::Passes, 4);
    let step = Compute::new(&mut g, 4, BufferMode::Write);
    g.link((&state.input, &state.item), (&step.input, "from"));
    g.link((&step.output, &step.item), (&state.output, &state.item));
    let (at, at_out) = step.x(&mut g);
    let held = g.add("read-buffer");
    g.link((&state.input, &state.item), (&held, "buffer"));
    g.link((&at, at_out), (&held, "index"));
    let made = g.add("read-buffer");
    g.link((&hist.output, &hist.item), (&made, "buffer"));
    g.link((&at, at_out), (&made, "index"));
    let sum = g.add("add");
    g.link((&held, "value"), (&sum, "operands"));
    g.link((&made, "value"), (&sum, "operands"));
    step.write(&mut g, (&sum, "result"), (&at, at_out));
    let read = state.shown(&mut g);
    g.set(&state.input, ITERATIONS_HANDLE, 3.0);
    // Columns 0 and 1 of 10 are in bins 0 and 1 three times, the others twice.
    for (bin, count) in [30, 30, 20, 20].into_iter().enumerate() {
        assert_eq!(
            state.element(&mut g, &read, bin as u32),
            f64::from(count * 3)
        );
    }
    validated(&g.program().plan);
}

/// What a loop's next state doesn't reach is 0.
#[test]
fn a_shorter_next_buffer_leaves_the_rest_at_zero() {
    let mut g = TestGraph::new();
    let short = counted(&mut g, 3);
    let state = State::new(&mut g, ZoneKind::Passes, 8);
    g.link((&short.output, &short.item), (&state.output, &state.item));
    let read = state.shown(&mut g);
    g.set(&state.input, ITERATIONS_HANDLE, 2.0);
    assert_eq!(state.element(&mut g, &read, 2), 3.0);
    assert_eq!(state.element(&mut g, &read, 3), 0.0);
}

/// A simulation adding one to each of its elements every frame.
fn counting_simulation() -> (TestGraph, State) {
    let mut g = TestGraph::new();
    let state = State::new(&mut g, ZoneKind::Simulation, 100);
    let step = Compute::new(&mut g, 100, BufferMode::Write);
    g.link((&state.input, &state.item), (&step.input, "from"));
    g.link((&step.output, &step.item), (&state.output, &state.item));
    let (x, x_out) = step.x(&mut g);
    let held = g.add("read-buffer");
    g.link((&state.input, &state.item), (&held, "buffer"));
    g.link((&x, x_out), (&held, "index"));
    let one = value(&mut g, WgslType::U32, 1.0);
    let sum = g.add("add");
    g.link((&held, "value"), (&sum, "operands"));
    g.link((&one, "value"), (&sum, "operands"));
    step.write(&mut g, (&sum, "result"), (&x, x_out));
    state.shown(&mut g);
    (g, state)
}

#[test]
fn a_simulation_copies_its_buffer_after_what_writes_it() {
    let (g, state) = counting_simulation();
    let plan = g.program().plan;
    validated(&plan);
    assert!(
        plan.resources
            .iter()
            .any(|r| matches!(r, ResourceDecl::StateBuffer { .. })),
        "{:?}",
        plan.resources
    );
    let at = |f: &dyn Fn(&PlanNode) -> bool| plan.passes.iter().position(f).expect("there");
    let target = format!("buffer:{}:{}", state.input, state.item);
    let copy = at(&|n| matches!(n, PlanNode::Copy(c) if c.source.is_some()));
    let compute = at(&|n| matches!(n, PlanNode::Pass(p) if p.program.compute().is_some()));
    assert!(compute < copy, "{target}: {:?}", plan.passes);
    to_player_plan(&plan).expect("the plan is readable");
}

#[test]
fn a_skip_of_a_buffer_simulation_is_a_frame_value() {
    let (mut g, state) = counting_simulation();
    g.set(&state.output, SKIP_HANDLE, true);
    let plan = g.program().plan;
    validated(&plan);
    assert!(
        plan.passes
            .iter()
            .any(|n| matches!(n, PlanNode::Copy(c) if c.keep.is_some())),
        "{:?}",
        plan.passes
    );
}

#[test]
fn a_simulation_holds_textures_and_buffers_at_once() {
    let (mut g, state) = counting_simulation();
    let texture = g
        .model
        .add_zone_item(&state.input, HandleType::Fixed(WgslType::Texture), None)
        .expect("a texture item");
    let sample = g.add("sample-texture");
    g.link((&state.input, &texture.id), (&sample, "texture"));
    g.link((&sample, "color"), (&state.output, &texture.id));
    let shown = g.add("sample-texture");
    g.link((&state.output, &texture.id), (&shown, "texture"));
    let read = g.add("read-buffer");
    g.link((&state.output, &state.item), (&read, "buffer"));
    let sum = g.add("add");
    g.link((&shown, "color"), (&sum, "operands"));
    g.link((&read, "value"), (&sum, "operands"));
    let out = g.output();
    g.link((&sum, "result"), (&out, "color"));
    let plan = g.program().plan;
    validated(&plan);
    to_player_plan(&plan).expect("the plan is readable");
}

#[test]
fn dragging_a_buffer_onto_a_state_zone_makes_an_item() {
    for kind in [ZoneKind::Simulation, ZoneKind::Passes] {
        let mut g = TestGraph::new();
        let made = counted(&mut g, 4);
        let input = g
            .model
            .create_zone(kind, Point::default())
            .expect("a state zone");
        let link = Connection::new(&made.output, &made.item, &input, NEW_ITEM_HANDLE);
        assert!(g.model.is_valid_connection(&link), "{kind:?}");
        g.model
            .apply(&Command::Connect { connection: link })
            .expect("applies");
        let items = g.model.zone_items_of(&input);
        let item = items.last().expect("an item");
        assert_eq!(item.ty, HandleType::Fixed(U32), "{kind:?}");
        assert_eq!(item.buffer, None);
        g.model.undo();
        assert_eq!(g.model.zone_items_of(&input).len(), 1);
    }
}

#[test]
fn a_state_buffer_item_is_added_and_changed_in_one_undo_step_each() {
    let mut g = TestGraph::new();
    let input = g
        .model
        .create_zone(ZoneKind::Simulation, Point::default())
        .expect("a zone");
    let item = g.model.zone_items_of(&input)[0].id.clone();
    let commands = [
        Command::SetZoneItemType {
            zone_id: input.clone(),
            item_id: item,
            ty: HandleType::Fixed(U32),
        },
        Command::AddZoneItem {
            zone_id: input.clone(),
            ty: HandleType::Fixed(U32),
            label: None,
        },
    ];
    for command in commands {
        let before = g.model.zone_items_of(&input);
        g.model.apply(&command).expect("applies");
        assert_ne!(g.model.zone_items_of(&input), before, "{command:?}");
        g.model.undo();
        assert_eq!(g.model.zone_items_of(&input), before, "{command:?}");
        g.model.apply(&command).expect("applies");
    }
}
