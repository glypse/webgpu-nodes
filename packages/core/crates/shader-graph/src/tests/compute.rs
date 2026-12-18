//! Compute passes: their programs, how plans order and reuse them, and their player plan.

use std::rc::Rc;

use crate::assets::{Asset, AssetFile, AssetKind, asset_file};
use crate::codegen::{ComputeTarget, PLAN_TARGET, PassProgram, ShaderOptions, to_player_plan};
use crate::compatibility::NodePath;
use crate::graph::ROOT_ID;
use crate::nodes::COMPUTE_INVERT;
use crate::passes::TextureFormat;
use crate::testing::{TestGraph, validate_compute};

fn photo() -> Asset {
    Asset::Image(AssetFile {
        id: "photo".into(),
        name: "Photo".into(),
        file: asset_file(AssetKind::Image, "photo", "photo.png"),
        mime: "image/png".into(),
        bytes: 3,
        hash: "c".repeat(64),
        width: 4,
        height: 4,
    })
}

/// An image inverted by Compute Invert, then sampled at the UV: the pass drawing the
/// inversion is compute, and the sample reads it. Returns the sample node's id.
fn inverted_then_sampled() -> (TestGraph, String) {
    let mut g = TestGraph::new();
    g.model.add_asset(photo());
    let image = g.add("image");
    g.model.set_node_asset(&image, Some("photo"));
    let invert = g.add(COMPUTE_INVERT);
    let uv = g.add("uv");
    let sample = g.add("sample-texture");
    let out = g.output();
    g.link((&image, "texture"), (&invert, "texture"));
    g.link((&invert, "texture"), (&sample, "texture"));
    g.link((&uv, "uv"), (&sample, "uv"));
    g.link((&sample, "color"), (&out, "color"));
    (g, sample)
}

#[test]
fn a_compute_pass_is_a_compute_program_naga_validates() {
    let program = ComputeTarget {
        input: crate::passes::TextureSource::Empty,
        output: "inverted".to_owned(),
        format: TextureFormat::Rgba16Float,
        node: NodePath {
            path: Vec::new(),
            node: "invert".to_owned(),
        },
    }
    .program()
    .expect("the test body generates");
    let code = PassProgram::Compute(program.clone()).code().to_owned();
    validate_compute(&code, &program.entry);
    assert_eq!(program.workgroup_size, [8, 8]);
    assert_eq!(program.domain.resource, "inverted");
    assert_eq!(program.storage.len(), 1);
    assert_eq!(program.storage[0].binding, 4);
    assert_eq!(program.textures[0].binding, 3);
}

#[test]
fn a_render_pass_reads_the_compute_pass_that_wrote_its_texture() {
    let (g, _) = inverted_then_sampled();
    let plan = g.program().plan;
    let passes = plan.flat_passes();
    assert_eq!(passes.len(), 2);
    assert!(passes[0].program.compute().is_some());
    assert_eq!(passes[0].writes.len(), 1);
    assert_eq!(passes[1].writes, [PLAN_TARGET.to_owned()]);
    assert!(passes[1].program.render().is_some());
    assert_eq!(passes[1].reads, passes[0].writes);
}

#[test]
fn a_compute_pass_is_dispatched_over_its_storage_texture() {
    let (g, _) = inverted_then_sampled();
    let (player, _) = to_player_plan(&g.program().plan).expect("the plan is readable");
    let pass = player
        .nodes
        .iter()
        .find_map(|node| match node {
            player_plan::Node::Pass(pass) if pass.dispatch.is_some() => Some(pass),
            _ => None,
        })
        .expect("a compute pass");
    let dispatch = pass.dispatch.expect("dispatched");
    assert_eq!(dispatch.domain, 0);
    assert_eq!(dispatch.texels, [8, 8]);
    assert_eq!(pass.writes.len(), 1);
    assert!(matches!(
        player.resources[pass.writes[0] as usize],
        player_plan::Resource::Transient { .. }
    ));
}

#[test]
fn an_unchanged_compute_pass_is_reused_by_a_later_plan() {
    let (mut g, sample) = inverted_then_sampled();
    let options = ShaderOptions {
        uniform_scopes: vec![ROOT_ID.to_owned()],
        ..ShaderOptions::default()
    };
    let first = g.model.render_plan(&options).expect("plans");
    let before = first.plan.flat_passes()[0].wire.0.clone();
    // Changes the frame's pass only: the compute pass reads none of it.
    g.set(&sample, "interpolation", 1.0);
    let second = g.model.render_plan(&options).expect("plans");
    assert!(!Rc::ptr_eq(&first, &second), "the plan was regenerated");
    let after = &second.plan.flat_passes()[0].wire.0;
    assert!(Rc::ptr_eq(&before, after), "the compute pass was reused");
    assert_eq!(
        first.plan.flat_passes()[0].program,
        second.plan.flat_passes()[0].program
    );
}
