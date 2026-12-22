//! Buffer sockets and the storage buffers of plans and programs.

use std::rc::Rc;

use super::buffer_stubs::{self, Stub};
use super::compute::photo;
use crate::codegen::{
    BufferAccess, PLAN_TARGET, RenderPlan, ResourceDecl, ShaderOptions, plan_key, to_player_plan,
};
use crate::graph::{GraphIssue, GroupSide, Point, ROOT_ID, document_issues};
use crate::passes::FrameArg;
use crate::testing::{TestGraph, validate_compute, validate_wgsl};
use crate::types::{BufferElement, HandleType, WgslType};

const U32: WgslType = WgslType::Buffer(BufferElement::U32);

struct Fixture {
    g: TestGraph,
    zone: String,
    /// The node standing in for the buffer's maker, and one reading it through a link.
    made: String,
    reader: String,
    /// The node sampling the zone's texture in the frame.
    sample: String,
}

fn fixture() -> Fixture {
    let mut g = TestGraph::new();
    g.model.add_asset(photo());
    let made = g.add("reroute");
    g.model.update_node_data(&made, |d| {
        d.types.insert("in".to_owned(), U32);
    });
    let reader = g.add("reroute");
    g.link((&made, "out"), (&reader, "in"));
    let zone = g
        .model
        .create_zone(crate::zones::ZoneKind::Compute, Default::default())
        .expect("a compute zone");
    let output = g.model.zone_nodes(&zone).expect("paired").output.id;
    let item = g.model.zone_items_of(&zone)[0].id.clone();
    let sample = g.add("sample-texture");
    let out = g.output();
    g.link((&output, &item), (&sample, "texture"));
    g.link((&sample, "color"), (&out, "color"));
    Fixture {
        g,
        zone,
        made,
        reader,
        sample,
    }
}

impl Fixture {
    fn stub(&self, length: f64, access: BufferAccess) -> Stub {
        Stub {
            zone: self.zone.clone(),
            node: self.made.clone(),
            element: BufferElement::U32,
            length: FrameArg::Literal(length),
            access,
        }
    }

    fn id(&self) -> String {
        format!("buffer:{}:{}", self.zone, self.made)
    }
}

const WRITE: BufferAccess = BufferAccess::Write {
    atomic: false,
    fill: 0,
};
const MIN: BufferAccess = BufferAccess::Write {
    atomic: true,
    fill: u32::MAX,
};

fn options() -> ShaderOptions {
    ShaderOptions {
        uniform_scopes: vec![ROOT_ID.to_owned()],
        ..ShaderOptions::default()
    }
}

fn plan_with(access: BufferAccess) -> (Fixture, RenderPlan) {
    let f = fixture();
    let plan = buffer_stubs::with(
        vec![f.stub(64.0, access)],
        &[(&f.reader, "in")],
        &[],
        || f.g.program().plan,
    );
    (f, *plan)
}

#[test]
fn a_pass_reading_a_buffer_runs_after_the_dispatch_writing_it() {
    let (f, plan) = plan_with(WRITE);
    let passes = plan.flat_passes();
    assert_eq!(passes.len(), 2);
    let (compute, render) = (passes[0], passes[1]);
    let id = f.id();
    assert_eq!(compute.writes.len(), 2, "its texture, then its buffer");
    assert_eq!(compute.writes[1], id);
    assert_eq!(render.writes, [PLAN_TARGET.to_owned()]);
    assert!(render.reads.contains(&id));
    assert!(
        plan.resources
            .iter()
            .any(|r| matches!(r, ResourceDecl::Buffer {
        id: found,
        element: BufferElement::U32,
        length: FrameArg::Literal(n),
    } if *found == id && *n == 64.0))
    );
}

#[test]
fn a_buffer_is_read_write_where_written_and_read_only_where_read() {
    let (_, plan) = plan_with(WRITE);
    let passes = plan.flat_passes();
    let compute = passes[0].program.compute().expect("compute");
    let render = passes[1].program.render().expect("render");
    validate_compute(&compute.code, &compute.entry);
    validate_wgsl(&render.code);
    assert!(
        compute
            .code
            .contains("var<storage, read_write> runtime_buffer_0: array<u32>;"),
        "{}",
        compute.code
    );
    assert!(
        render
            .code
            .contains("var<storage, read> runtime_buffer_0: array<u32>;"),
        "{}",
        render.code
    );
    // After the storage textures.
    assert_eq!(compute.buffers[0].binding, compute.storage[0].binding + 1);
}

#[test]
fn a_buffer_written_atomically_has_atomic_elements_there_only() {
    let (_, plan) = plan_with(MIN);
    let passes = plan.flat_passes();
    let compute = passes[0].program.compute().expect("compute");
    validate_compute(&compute.code, &compute.entry);
    assert!(
        compute.code.contains("array<atomic<u32>>"),
        "{}",
        compute.code
    );
    assert!(compute.code.contains("atomicAdd"));
    assert!(!passes[1].program.code().contains("atomic"));
}

#[test]
fn a_dispatch_reading_the_buffer_it_writes_is_refused() {
    let f = fixture();
    let own: &[(&str, &str)] = &[(&f.reader, "in")];
    let result = buffer_stubs::with(vec![f.stub(64.0, WRITE)], &[], own, || f.g.model.generate());
    let error = result.map(|_| ()).expect_err("refused").to_string();
    assert!(error.contains("while it writes it"), "{error}");
}

#[test]
fn a_new_length_keeps_the_programs_and_an_edit_elsewhere_keeps_the_dispatch() {
    let mut f = fixture();
    let reader = f.reader.clone();
    let canvas: &[(&str, &str)] = &[(&reader, "in")];
    let stub = f.stub(64.0, WRITE);
    let first = buffer_stubs::with(vec![stub], canvas, &[], || {
        f.g.model.render_plan(&options()).expect("plans")
    });
    let sample = f.sample.clone();
    f.g.set(&sample, "interpolation", 1.0);
    let stub = f.stub(64.0, WRITE);
    let second = buffer_stubs::with(vec![stub], canvas, &[], || {
        f.g.model.render_plan(&options()).expect("plans")
    });
    assert!(Rc::ptr_eq(
        &first.plan.flat_passes()[0].wire.0,
        &second.plan.flat_passes()[0].wire.0
    ));

    // Another edit of the frame's pass, so the cached first plan isn't what's asked for.
    let uv = f.g.add("uv");
    f.g.link((&uv, "uv"), (&sample, "uv"));
    let stub = f.stub(128.0, WRITE);
    let third = buffer_stubs::with(vec![stub], canvas, &[], || {
        f.g.model.render_plan(&options()).expect("plans")
    });
    assert!(!Rc::ptr_eq(
        &first.plan.flat_passes()[0].wire.0,
        &third.plan.flat_passes()[0].wire.0
    ));
    assert_eq!(
        first.plan.flat_passes()[0].program.code(),
        third.plan.flat_passes()[0].program.code()
    );
    let mut longer = first.plan.clone();
    for resource in &mut longer.resources {
        if let ResourceDecl::Buffer { length, .. } = resource {
            *length = FrameArg::Literal(128.0);
        }
    }
    assert_eq!(plan_key(&first.plan), plan_key(&longer));
    assert!(third.plan.resources.iter().any(
        |r| matches!(r, ResourceDecl::Buffer { length: FrameArg::Literal(n), .. } if *n == 128.0)
    ));
}

#[test]
fn the_player_binds_a_buffer_and_keeps_it_out_of_the_storage_textures() {
    let (_, plan) = plan_with(MIN);
    let (player, _) = to_player_plan(&plan).expect("the plan is readable");
    let passes: Vec<&player_plan::Pass> = player
        .nodes
        .iter()
        .filter_map(|node| match node {
            player_plan::Node::Pass(pass) => Some(pass),
            player_plan::Node::Loop(_) => None,
        })
        .collect();
    let buffers = |pass: &player_plan::Pass| -> Vec<(u32, Option<u32>)> {
        pass.bindings
            .iter()
            .filter_map(|b| match b.source {
                player_plan::Source::Buffer { resource, fill } => Some((resource, fill)),
                _ => None,
            })
            .collect()
    };
    let written = buffers(passes[0]);
    let buffer = written[0].0;
    assert_eq!(written, [(buffer, Some(u32::MAX))]);
    assert_eq!(buffers(passes[1]), [(buffer, None)]);
    assert!(matches!(
        player.resources[buffer as usize],
        player_plan::Resource::Buffer { stride: 4, .. }
    ));
    assert_eq!(passes[0].writes.len(), 1);
}

/// A group passing its buffer input to its buffer output through a reroute.
fn pass_through(g: &mut TestGraph) -> (String, String, String, String) {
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
    for (side, handle) in [(GroupSide::Input, &input), (GroupSide::Output, &output)] {
        g.model
            .set_handle_type(&key, side, handle, HandleType::Fixed(U32));
    }
    (call, key, input, output)
}

#[test]
fn a_buffer_is_followed_through_a_group() {
    let mut f = fixture();
    let (call, key, input, output) = pass_through(&mut f.g);
    // Retyping the sockets drops the group's own link; make it again inside.
    f.g.model.enter_group(&call);
    let body = f.g.model.active_document();
    let find = |ty: &str| {
        body.nodes()
            .iter()
            .find(|n| n.is(ty))
            .expect("there")
            .id
            .clone()
    };
    let (start, end) = (
        find(crate::graph::GROUP_INPUT),
        find(crate::graph::GROUP_OUTPUT),
    );
    if !body.edges_into(&end).any(|e| e.target_handle == output) {
        f.g.link((&start, &input), (&end, &output));
    }
    f.g.model.exit_group();
    let (made, reader) = (f.made.clone(), f.reader.clone());
    f.g.link((&made, "out"), (&call, &input));
    f.g.link((&call, &output), (&reader, "in"));
    let plan = buffer_stubs::with(vec![f.stub(64.0, WRITE)], &[(&reader, "in")], &[], || {
        f.g.program().plan
    });
    assert!(
        plan.flat_passes()
            .last()
            .expect("a pass")
            .reads
            .contains(&f.id())
    );
    let _ = key;
}

#[test]
fn a_buffer_links_only_to_its_own_type_and_is_not_offered() {
    let mut f = fixture();
    let math = f.g.add("add");
    let sample = f.g.add("sample-texture");
    for (node, input) in [(&math, "a"), (&sample, "texture")] {
        let link = crate::graph::Connection::new(&f.made, "out", node, input);
        assert!(!f.g.model.is_valid_connection(&link), "{input}");
    }
    f.g.model.set_node_type(&f.reader, Some(U32));
    let reader = f.g.model.root().node(&f.reader).expect("there");
    assert!(reader.data.types.is_empty());
}

#[test]
fn the_project_takes_no_buffer_input() {
    let mut f = fixture();
    assert!(
        f.g.model
            .add_handle(
                ROOT_ID,
                GroupSide::Input,
                HandleType::Fixed(U32),
                None,
                None
            )
            .is_none()
    );
    let (_, key, ..) = pass_through(&mut f.g);
    let definition = f.g.model.project().document(&key).expect("defined");
    assert!(document_issues(&key, definition).is_empty());
    assert!(
        document_issues(ROOT_ID, definition)
            .iter()
            .any(|i| matches!(i, GraphIssue::RootBuffer { .. }))
    );
}
