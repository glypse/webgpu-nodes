//! Buffer items, Read Buffer, Buffer Length, and the storage buffers of plans
//! and programs.

use crate::codegen::{
    PLAN_TARGET, RenderPlan, ResourceDecl, ShaderOptions, plan_key, to_player_plan,
};
use crate::evaluate::{EvalOptions, evaluate_with};
use crate::graph::{
    Command, GraphIssue, GraphModel, GraphProject, GroupSide, Point, ROOT_ID, document_issues,
};
use crate::testing::{TestGraph, validate_compute, validate_wgsl};
use crate::types::{BufferElement, BufferMode, HandleType, InputValue, WgslType};
use crate::zones::{DOMAIN_OF_SIZE, DOMAIN_SETTING, TEXELS_SETTING, WORKGROUP_SETTING, ZoneKind};
use player_core::commands::{CREATE_BUFFER, DISPATCH};
use player_core::player::{ColourSpace, FrameInputs, Player};
use player_plan::MAX_BUFFER_BYTES;

const U32: WgslType = WgslType::Buffer(BufferElement::U32);

/// A node holding the scalar `x`, read at its `value` output.
pub(super) fn value(g: &mut TestGraph, ty: WgslType, x: f64) -> String {
    let node = g.add("declare");
    g.force_type(&node, ty);
    g.set(&node, "x", x);
    node
}

/// A component of the zone's `texel`.
fn texel(g: &mut TestGraph, input: &str, component: &'static str) -> (String, &'static str) {
    let split = g.add("separate-vector");
    g.link((input, "texel"), (&split, "v"));
    (split, component)
}

/// A compute zone with one buffer item only, its value and index linked by a test.
struct Zone {
    g: TestGraph,
    input: String,
    output: String,
    item: String,
}

impl Zone {
    fn new(element: BufferElement, mode: BufferMode) -> Self {
        let mut g = TestGraph::new();
        let input = g
            .model
            .create_zone(ZoneKind::Compute, Point::default())
            .expect("a compute zone");
        let output = g.model.zone_nodes(&input).expect("paired").output.id;
        let item = g.model.zone_items_of(&input)[0].id.clone();
        g.model
            .set_zone_item_type(&input, &item, HandleType::Fixed(WgslType::Buffer(element)));
        g.model.set_zone_item_mode(&input, &item, mode);
        let mut zone = Self {
            g,
            input,
            output,
            item,
        };
        zone.domain(8, 8);
        zone
    }

    fn domain(&mut self, width: i32, height: i32) {
        self.g.set(
            &self.output.clone(),
            "domain_size",
            InputValue::vector(&[f64::from(width), f64::from(height)]),
        );
    }

    fn length(&mut self, length: u32) {
        let input = format!("length:{}", self.item);
        self.g.set(&self.output.clone(), &input, f64::from(length));
    }

    fn index_input(&self) -> String {
        format!("index:{}", self.item)
    }

    /// Writes `value` at `index`, both nodes' outputs.
    fn write(&mut self, value: (&str, &str), index: (&str, &str)) {
        let (output, item, at) = (self.output.clone(), self.item.clone(), self.index_input());
        self.g.link(value, (&output, &item));
        self.g.link(index, (&output, &at));
    }

    /// A node computing the invocation's texel index as `y * width + x`, inside the zone.
    fn texel_index(&mut self, width: u32) -> (String, &'static str) {
        let input = self.input.clone();
        let (x, x_out) = texel(&mut self.g, &input, "x");
        let (y, y_out) = texel(&mut self.g, &input, "y");
        let width = value(&mut self.g, WgslType::U32, f64::from(width));
        let scaled = self.g.add("mul");
        self.g.link((&y, y_out), (&scaled, "operands"));
        self.g.link((&width, "value"), (&scaled, "operands"));
        let sum = self.g.add("add");
        self.g.link((&scaled, "result"), (&sum, "operands"));
        self.g.link((&x, x_out), (&sum, "operands"));
        (sum, "result")
    }

    /// A Read Buffer of the item outside the zone at the stored `index`.
    fn reader(&mut self, index: u32) -> String {
        let read = self.g.add("read-buffer");
        self.g.link(
            (&self.output.clone(), &self.item.clone()),
            (&read, "buffer"),
        );
        self.g.set(&read, "index", f64::from(index));
        read
    }

    /// The reader's value drawn by the frame.
    fn shown(&mut self, index: u32) -> String {
        let read = self.reader(index);
        let out = self.g.output();
        self.g.link((&read, "value"), (&out, "color"));
        read
    }

    fn elements(&mut self, count: u32) -> Vec<f64> {
        let read = self.reader(0);
        (0..count)
            .map(|i| {
                self.g.set(&read, "index", f64::from(i));
                self.g.eval(&read, "value")[0]
            })
            .collect()
    }

    fn resource(&self) -> String {
        format!("buffer:{}:{}", self.input, self.item)
    }
}

fn options() -> ShaderOptions {
    ShaderOptions {
        uniform_scopes: vec![ROOT_ID.to_owned()],
        ..ShaderOptions::default()
    }
}

pub(super) fn validated(plan: &RenderPlan) {
    for pass in plan.flat_passes() {
        match pass.program.compute() {
            Some(compute) => validate_compute(&compute.code, &compute.entry),
            None => validate_wgsl(pass.program.code()),
        }
    }
}

/// A zone adding one to element `x % 4` for each texel of an 8 by 8 domain.
fn counting() -> Zone {
    let mut zone = Zone::new(BufferElement::U32, BufferMode::Add);
    let input = zone.input.clone();
    let (x, x_out) = texel(&mut zone.g, &input, "x");
    let four = value(&mut zone.g, WgslType::U32, 4.0);
    let modulo = zone.g.add("mod");
    zone.g.link((&x, x_out), (&modulo, "a"));
    zone.g.link((&four, "value"), (&modulo, "b"));
    let one = value(&mut zone.g, WgslType::U32, 1.0);
    zone.write((&one, "value"), (&modulo, "result"));
    zone.length(5);
    zone
}

#[test]
fn a_zone_with_buffer_items_only_is_dispatched_over_its_domain_size() {
    let mut zone = counting();
    zone.shown(0);
    let plan = zone.g.program().plan;
    let passes = plan.flat_passes();
    assert_eq!(passes.len(), 2);
    let (compute, render) = (passes[0], passes[1]);
    assert_eq!(compute.writes, [zone.resource()]);
    assert_eq!(render.writes, [PLAN_TARGET.to_owned()]);
    assert!(render.reads.contains(&zone.resource()));
    validated(&plan);
    // The render pass reads a buffer, which WebGL 2 has none of: that is the zone's
    // requirement to report, not a failed translation.
    assert!(
        zone.g
            .model
            .diagnostics(&[], None)
            .iter()
            .all(|d| d.code != "webgl2-glsl-failed")
    );
    let program = compute.program.compute().expect("compute");
    assert!(
        program.code.contains("array<atomic<u32>>"),
        "{}",
        program.code
    );
    assert!(program.code.contains("atomicAdd"), "{}", program.code);
    assert!(!render.program.code().contains("atomic"));
    assert!(
        plan.resources.iter().any(|r| matches!(
            r,
            ResourceDecl::Buffer {
                element: BufferElement::U32,
                ..
            }
        )),
        "{:?}",
        plan.resources
    );
    let (player, _) = to_player_plan(&plan).expect("the plan is readable");
    let dispatched: Vec<_> = player
        .nodes
        .iter()
        .filter_map(|node| match node {
            player_plan::Node::Pass(pass) => pass.dispatch,
            player_plan::Node::Loop(_) | player_plan::Node::Copy(_) => None,
        })
        .collect();
    assert!(matches!(
        dispatched[0].over,
        player_plan::DispatchOver::Size(player_plan::Size::Pixels { .. })
    ));
}

#[test]
fn atomic_adds_are_counted_by_the_cpu_and_an_index_past_the_end_writes_nothing() {
    let mut zone = counting();
    assert_eq!(zone.elements(5), [16.0, 16.0, 16.0, 16.0, 0.0]);
    // Past the end reads the last element.
    let read = zone.reader(100);
    assert_eq!(zone.g.eval(&read, "value"), [0.0]);
    // With two elements, what's written to the others goes nowhere.
    zone.length(2);
    assert_eq!(zone.elements(3), [16.0, 16.0, 16.0]);
}

#[test]
fn elements_min_and_max_leave_untouched_read_as_their_identity() {
    for (mode, element, identity, written) in [
        (
            BufferMode::Min,
            BufferElement::U32,
            f64::from(u32::MAX),
            0.0,
        ),
        (BufferMode::Max, BufferElement::U32, 0.0, 63.0),
        (
            BufferMode::Min,
            BufferElement::I32,
            f64::from(i32::MAX),
            0.0,
        ),
        (
            BufferMode::Max,
            BufferElement::I32,
            f64::from(i32::MIN),
            63.0,
        ),
    ] {
        let mut zone = Zone::new(element, mode);
        let (index, out) = zone.texel_index(8);
        let sum = zone.g.add("add");
        zone.g.force_type(&sum, element.ty());
        zone.g.link((&index, out), (&sum, "operands"));
        let first = value(&mut zone.g, WgslType::U32, 0.0);
        zone.write((&sum, "result"), (&first, "value"));
        zone.length(2);
        assert_eq!(
            zone.elements(2),
            [written, identity],
            "{mode:?} {element:?}"
        );
        zone.shown(1);
        let plan = zone.g.program().plan;
        validated(&plan);
        let fill = mode.fill(element);
        let (player, _) = to_player_plan(&plan).expect("the plan is readable");
        assert!(player.nodes.iter().any(|node| matches!(
            node,
            player_plan::Node::Pass(pass) if pass.bindings.iter().any(|b| matches!(
                b.source,
                player_plan::Source::Buffer { fill: Some(f), .. } if f == fill
            ))
        )));
    }
}

#[test]
fn plain_writes_keep_the_last_invocation_and_vectors_take_sixteen_bytes() {
    let mut zone = Zone::new(BufferElement::Vec3f, BufferMode::Write);
    let (index, out) = zone.texel_index(8);
    let zero = value(&mut zone.g, WgslType::U32, 0.0);
    zone.write((&index, out), (&zero, "value"));
    let read = zone.reader(0);
    assert_eq!(zone.g.eval(&read, "value"), [63.0, 63.0, 63.0]);
    zone.shown(0);
    let plan = zone.g.program().plan;
    validated(&plan);
}

#[test]
fn a_mode_and_an_element_that_do_not_go_together_are_refused() {
    let mut zone = Zone::new(BufferElement::F32, BufferMode::Add);
    let mode = |zone: &Zone| zone.g.model.zone_items_of(&zone.input)[0].buffer;
    assert_eq!(mode(&zone), Some(BufferMode::Write));
    let (input, item) = (zone.input.clone(), zone.item.clone());
    zone.g
        .model
        .set_zone_item_type(&input, &item, HandleType::Fixed(U32));
    zone.g
        .model
        .set_zone_item_mode(&input, &item, BufferMode::Add);
    assert_eq!(mode(&zone), Some(BufferMode::Add));
    // A vector element takes no atomic mode.
    let vector = WgslType::Buffer(BufferElement::Vec2u);
    zone.g
        .model
        .set_zone_item_type(&input, &item, HandleType::Fixed(vector));
    assert_eq!(mode(&zone), Some(BufferMode::Write));
}

#[test]
fn repeat_zones_carry_no_buffers() {
    let mut g = TestGraph::new();
    let input = g
        .model
        .create_zone(ZoneKind::Repeat, Point::default())
        .expect("a zone");
    assert!(
        g.model
            .add_zone_item(&input, HandleType::Fixed(U32), None)
            .is_none()
    );
}

#[test]
fn each_buffer_command_is_one_undo_step() {
    let mut g = TestGraph::new();
    let input = g
        .model
        .create_zone(ZoneKind::Compute, Point::default())
        .expect("a zone");
    let output = g.model.zone_nodes(&input).expect("paired").output.id;
    let item = g.model.zone_items_of(&input)[0].id.clone();
    let commands = [
        Command::SetZoneItemType {
            zone_id: input.clone(),
            item_id: item.clone(),
            ty: HandleType::Fixed(U32),
        },
        Command::SetZoneItemMode {
            zone_id: input.clone(),
            item_id: item.clone(),
            mode: BufferMode::Max,
        },
        Command::AddZoneItem {
            zone_id: input.clone(),
            ty: HandleType::Fixed(WgslType::Buffer(BufferElement::F32)),
            label: None,
        },
        Command::SetSetting {
            node_id: output,
            key: DOMAIN_SETTING.to_owned(),
            value: DOMAIN_OF_SIZE.to_owned(),
        },
    ];
    for command in commands {
        let before = serde_json::to_string(g.model.project()).expect("serialises");
        g.model.apply(&command).expect("applies");
        let after = serde_json::to_string(g.model.project()).expect("serialises");
        assert_ne!(before, after, "{command:?}");
        assert!(g.model.undo(), "{command:?}");
        assert_eq!(
            serde_json::to_string(g.model.project()).expect("serialises"),
            before,
            "{command:?}"
        );
        g.model.redo();
    }
}

#[test]
fn a_texture_zone_covers_a_size_only_when_told_to() {
    let mut g = TestGraph::new();
    let input = g
        .model
        .create_zone(ZoneKind::Compute, Point::default())
        .expect("a zone");
    let output = g.model.zone_nodes(&input).expect("paired").output.id;
    let inputs = |g: &TestGraph| {
        g.model
            .resolve_node_inputs(&output)
            .iter()
            .any(|i| i.id == "domain_size")
    };
    assert!(!inputs(&g));
    g.model
        .set_compute_setting(&output, DOMAIN_SETTING, DOMAIN_OF_SIZE)
        .expect("accepted");
    assert!(inputs(&g));
    let size = g.add("declare");
    g.force_type(&size, WgslType::Vec2i);
    g.link((&size, "value"), (&output, "domain_size"));
    let item = g.model.zone_items_of(&input)[0].id.clone();
    g.model
        .set_compute_setting(&output, DOMAIN_SETTING, &item)
        .expect("accepted");
    assert!(!inputs(&g));
    assert!(g.model.root().edges_into(&output).next().is_none());
}

#[test]
fn an_invocation_outside_the_domain_writes_no_texel() {
    let mut g = TestGraph::new();
    let input = g
        .model
        .create_zone(ZoneKind::Compute, Point::default())
        .expect("a zone");
    let output = g.model.zone_nodes(&input).expect("paired").output.id;
    let item = g.model.zone_items_of(&input)[0].id.clone();
    let one = value(&mut g, WgslType::F32, 1.0);
    g.link((&one, "value"), (&output, &item));
    g.model
        .set_compute_setting(&output, DOMAIN_SETTING, DOMAIN_OF_SIZE)
        .expect("accepted");
    g.set(&output, "domain_size", InputValue::vector(&[2.0, 2.0]));
    let load = g.add("load-texel");
    g.link((&output, &item), (&load, "texture"));
    let at = |g: &mut TestGraph, x: f64| {
        g.set(&load, "texel", InputValue::vector(&[x, 0.0]));
        evaluate_with(
            &g.model,
            &load,
            "value",
            &EvalOptions {
                resolution: [4.0, 4.0],
                ..EvalOptions::default()
            },
            [0.5, 0.5],
        )
        .expect("evaluates")[0]
    };
    assert_eq!(at(&mut g, 1.0), 1.0);
    assert_eq!(at(&mut g, 2.0), 0.0);
    let out = g.output();
    g.link((&load, "value"), (&out, "color"));
    let plan = g.program().plan;
    validated(&plan);
    let compute = plan.flat_passes()[0].program.compute().expect("compute");
    assert!(
        compute
            .code
            .contains("all(runtime_texel < vec2u(runtime_domain))"),
        "{}",
        compute.code
    );
}

#[test]
fn buffer_length_is_a_frame_value_and_sizes_another_buffer() {
    let mut zone = counting();
    let length = zone.g.add("buffer-length");
    zone.g.link(
        (&zone.output.clone(), &zone.item.clone()),
        (&length, "buffer"),
    );
    assert_eq!(zone.g.eval(&length, "length"), [5.0]);
    // A second buffer as long as the first: the frame computes its length.
    let g = &mut zone.g;
    let other = g
        .model
        .create_zone(ZoneKind::Compute, Point::new(0.0, 900.0))
        .expect("a second zone");
    let made = g.model.zone_nodes(&other).expect("paired").output.id;
    let item = g.model.zone_items_of(&other)[0].id.clone();
    g.model
        .set_zone_item_type(&other, &item, HandleType::Fixed(U32));
    g.set(&made, "domain_size", InputValue::vector(&[1.0, 1.0]));
    g.link((&length, "length"), (&made, &format!("length:{item}")));
    let second = g.add("buffer-length");
    g.link((&made, &item), (&second, "buffer"));
    assert_eq!(g.eval(&second, "length"), [5.0]);
    let out = g.output();
    g.link((&second, "length"), (&out, "color"));
    let plan = g.program().plan;
    validated(&plan);
    assert_eq!(plan.flat_passes().len(), 3, "both dispatches and the frame");
}

#[test]
fn a_new_length_keeps_the_programs() {
    let mut zone = counting();
    zone.shown(0);
    let first = zone.g.model.render_plan(&options()).expect("plans");
    zone.length(128);
    let second = zone.g.model.render_plan(&options()).expect("plans");
    assert_eq!(
        first.plan.flat_passes()[1].program.code(),
        second.plan.flat_passes()[1].program.code()
    );
    assert_eq!(plan_key(&first.plan), plan_key(&second.plan));
}

#[test]
fn a_buffer_links_only_to_its_own_type() {
    let mut zone = counting();
    let math = zone.g.add("add");
    let sample = zone.g.add("sample-texture");
    for (node, input) in [(&math, "a"), (&sample, "texture")] {
        let link = crate::graph::Connection::new(&zone.output, &zone.item, node, input);
        assert!(!zone.g.model.is_valid_connection(&link), "{input}");
    }
    // Its own zone reading it would be a cycle.
    let read = zone.g.add("read-buffer");
    zone.g.link(
        (&zone.output.clone(), &zone.item.clone()),
        (&read, "buffer"),
    );
    let back = crate::graph::Connection::new(&read, "value", &zone.output, &zone.item);
    assert!(!zone.g.model.is_valid_connection(&back));
}

/// A group reading its buffer input at the first element.
fn reading_group(g: &mut TestGraph) -> (String, String, String) {
    let call = g.model.create_group(Point::default()).expect("a group");
    let key = g
        .model
        .root()
        .node(&call)
        .and_then(|n| n.definition_ref().map(str::to_owned))
        .expect("the definition");
    let definition = g.model.project().document(&key).expect("defined");
    let (input, output) = (
        definition.inputs[0].id.clone(),
        definition.outputs[0].id.clone(),
    );
    g.model
        .set_handle_type(&key, GroupSide::Input, &input, HandleType::Fixed(U32));
    g.model.set_handle_type(
        &key,
        GroupSide::Output,
        &output,
        HandleType::Fixed(WgslType::U32),
    );
    g.model.enter_group(&call);
    let find = |g: &TestGraph, ty: &str| {
        g.model
            .active_document()
            .nodes()
            .iter()
            .find(|n| n.is(ty))
            .expect("there")
            .id
            .clone()
    };
    let (start, end) = (
        find(g, crate::graph::GROUP_INPUT),
        find(g, crate::graph::GROUP_OUTPUT),
    );
    let read = g.add("read-buffer");
    g.link((&start, &input), (&read, "buffer"));
    g.link((&read, "value"), (&end, &output));
    g.model.exit_group();
    (call, input, output)
}

#[test]
fn one_group_reading_two_buffers_is_two_functions() {
    let mut first = counting();
    let (call, input, output) = reading_group(&mut first.g);
    // A second zone, writing seven at element 0.
    let g = &mut first.g;
    let zone = g
        .model
        .create_zone(ZoneKind::Compute, Point::new(0.0, 900.0))
        .expect("a second zone");
    let other = g.model.zone_nodes(&zone).expect("paired").output.id;
    let item = g.model.zone_items_of(&zone)[0].id.clone();
    g.model
        .set_zone_item_type(&zone, &item, HandleType::Fixed(U32));
    let seven = value(g, WgslType::U32, 7.0);
    g.link((&seven, "value"), (&other, &item));
    // Both zones must be dispatched: two calls of the group, added up.
    let second = g.model.duplicate_nodes(std::slice::from_ref(&call))[0].clone();
    let (made, made_item) = (first.output.clone(), first.item.clone());
    g.link((&made, &made_item), (&call, &input));
    g.link((&other, &item), (&second, &input));
    let sum = g.add("add");
    g.link((&call, &output), (&sum, "operands"));
    g.link((&second, &output), (&sum, "operands"));
    assert_eq!(g.eval(&sum, "result"), [23.0]);
    let out = g.output();
    g.link((&sum, "result"), (&out, "color"));
    let plan = g.program().plan;
    validated(&plan);
    let frame = plan.flat_passes().last().copied().expect("a pass");
    let code = frame.program.code();
    assert_eq!(code.matches("fn group_").count(), 2, "{code}");
    assert!(
        code.contains("runtime_buffer_0[") && code.contains("runtime_buffer_1["),
        "{code}"
    );
    assert_eq!(frame.program.buffers().len(), 2);
}

#[test]
fn the_project_takes_no_buffer_input() {
    let mut g = TestGraph::new();
    assert!(
        g.model
            .add_handle(
                ROOT_ID,
                GroupSide::Input,
                HandleType::Fixed(U32),
                None,
                None
            )
            .is_none()
    );
    reading_group(&mut g);
    let (key, definition) = g
        .model
        .project()
        .definitions
        .iter()
        .find(|(_, d)| d.inputs.iter().any(|i| i.ty.fixed() == Some(U32)))
        .expect("the group");
    assert!(document_issues(key, definition).is_empty());
    assert!(
        document_issues(ROOT_ID, definition)
            .iter()
            .any(|i| matches!(i, GraphIssue::RootBuffer { .. }))
    );
}

#[test]
fn a_saved_project_keeps_its_buffer_items_and_refuses_a_broken_one() {
    let zone = counting();
    let json = serde_json::to_string(zone.g.model.project()).expect("serialises");
    let loaded = GraphModel::new(GraphProject::from_json(&json).expect("loads"));
    assert_eq!(
        loaded.zone_items_of(&zone.input)[0].buffer,
        Some(BufferMode::Add)
    );
    let broken = json.replace(
        "\"buffer\":\"add\"",
        "\"buffer\":\"add\",\"format\":\"nope\"",
    );
    assert_ne!(broken, json);
    let float = json.replace(
        "\"type\":\"u32\",\"buffer\":\"add\"",
        "\"type\":\"f32\",\"buffer\":\"add\"",
    );
    assert_ne!(float, json, "{json}");
    assert!(GraphProject::from_json(&float).is_err());
}

#[test]
fn a_compute_zone_reads_another_zones_buffer_and_its_length() {
    let mut zone = counting();
    let g = &mut zone.g;
    let other = g
        .model
        .create_zone(ZoneKind::Compute, Point::new(0.0, 900.0))
        .expect("a second zone");
    let made = g.model.zone_nodes(&other).expect("paired").output.id;
    let item = g.model.zone_items_of(&other)[0].id.clone();
    g.model
        .set_zone_item_type(&other, &item, HandleType::Fixed(U32));
    g.set(&made, "domain_size", InputValue::vector(&[8.0, 1.0]));
    g.set(&made, &format!("length:{item}"), 8.0);
    // Element x of the second buffer is element x of the first plus its length,
    // the read clamped past the last one.
    let (x, x_out) = texel(g, &other, "x");
    let read = g.add("read-buffer");
    g.link((&zone.output, &zone.item), (&read, "buffer"));
    g.link((&x, x_out), (&read, "index"));
    let length = g.add("buffer-length");
    g.link((&zone.output, &zone.item), (&length, "buffer"));
    let sum = g.add("add");
    g.link((&read, "value"), (&sum, "operands"));
    g.link((&length, "length"), (&sum, "operands"));
    g.link((&sum, "result"), (&made, &item));
    g.link((&x, x_out), (&made, &format!("index:{item}")));
    let element = g.add("read-buffer");
    g.link((&made, &item), (&element, "buffer"));
    let values: Vec<f64> = (0..8)
        .map(|i| {
            g.set(&element, "index", f64::from(i));
            g.eval(&element, "value")[0]
        })
        .collect();
    assert_eq!(values, [21.0, 21.0, 21.0, 21.0, 5.0, 5.0, 5.0, 5.0]);
    let out = g.output();
    g.link((&element, "value"), (&out, "color"));
    let plan = g.program().plan;
    validated(&plan);
    assert_eq!(plan.flat_passes().len(), 3);
}

#[test]
fn a_dragged_buffer_is_offered_only_what_takes_it() {
    let zone = counting();
    let pending = crate::catalog::Pending {
        node: zone.output.clone(),
        handle: zone.item.clone(),
        from_output: true,
    };
    let entries = crate::catalog::add_menu_entries(&zone.g.model);
    let found = crate::catalog::connectable_entries(&zone.g.model, &entries, &pending);
    let labels: Vec<&str> = found.iter().map(|e| e.label.as_str()).collect();
    assert!(labels.contains(&"Read Buffer"), "{labels:?}");
    assert!(labels.contains(&"Buffer Length"), "{labels:?}");
    assert!(!labels.iter().any(|l| l.ends_with("Zone")), "{labels:?}");
}

/// The bytes of each buffer the player makes for the first frame, and the
/// workgroups of each dispatch.
fn recorded(zone: &mut Zone) -> (Vec<u32>, Vec<[u32; 2]>) {
    let plan = zone.g.program().plan;
    let (player_plan, program) = to_player_plan(&plan).expect("the plan is readable");
    let mut player = Player::load(player_plan, program).expect("the player loads");
    player.set_canvas(4, 4);
    let inputs = FrameInputs {
        time: 0.0,
        delta: 0.0,
        frame: 0.0,
    };
    player
        .frame(inputs, ColourSpace::Srgb, None, false)
        .expect("the frame records");
    let words = player.commands();
    let (mut buffers, mut dispatches) = (Vec::new(), Vec::new());
    let mut at = 0;
    while at + 1 < words.len() {
        match words[at] {
            CREATE_BUFFER => buffers.push(words[at + 3]),
            DISPATCH => dispatches.push([words[at + 3], words[at + 4]]),
            _ => {}
        }
        at += words[at + 1] as usize;
    }
    (buffers, dispatches)
}

#[test]
fn a_long_buffer_has_every_element_asked_for() {
    for length in [1_000_000, 2_073_600, 8_294_400, MAX_BUFFER_BYTES / 4] {
        let mut zone = counting();
        zone.length(length);
        zone.shown(0);
        assert_eq!(recorded(&mut zone).0, [length * 4]);
    }
}

/// A zone adding one to its buffer's first element from every texel of its domain.
fn tally(width: i32, height: i32, texels: &str) -> Zone {
    let mut zone = Zone::new(BufferElement::U32, BufferMode::Add);
    zone.domain(width, height);
    let output = zone.output.clone();
    for (setting, value) in [(TEXELS_SETTING, texels), (WORKGROUP_SETTING, "4x4")] {
        zone.g
            .model
            .set_compute_setting(&output, setting, value)
            .expect("accepted");
    }
    let one = value(&mut zone.g, WgslType::U32, 1.0);
    let zero = value(&mut zone.g, WgslType::U32, 0.0);
    zone.write((&one, "value"), (&zero, "value"));
    zone.length(1);
    zone
}

#[test]
fn a_domain_longer_than_any_texture_is_covered() {
    let mut zone = tally(16, 129_600, "4x4");
    assert_eq!(zone.elements(1), [2_073_600.0]);
    zone.shown(0);
    assert_eq!(recorded(&mut zone).1, [[4, 32_400]]);
}

#[test]
fn a_domain_stops_at_the_most_workgroups_a_dispatch_has() {
    let mut zone = tally(1, 70_000, "1x1");
    assert_eq!(zone.elements(1), [65_535.0]);
    zone.shown(0);
    assert_eq!(recorded(&mut zone).1, [[1, 65_535]]);
}
