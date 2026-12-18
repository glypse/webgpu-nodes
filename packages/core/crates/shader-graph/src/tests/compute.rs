//! Compute passes: their programs, and how plans order and reuse them.

use std::rc::Rc;

use crate::codegen::{
    COMPUTE_TEST_TARGETS, CodegenError, ComputeTarget, PLAN_TARGET, PassProgram, ShaderOptions,
};
use crate::graph::ROOT_ID;
use crate::passes::{TextureFormat, TextureSource};
use crate::testing::{TestGraph, validate_compute};

/// Makes the pass of texture `id` a compute pass inverting `input` into it.
fn invert_into(id: &str, input: TextureSource) {
    COMPUTE_TEST_TARGETS.with_borrow_mut(|targets| {
        targets.push((
            id.to_owned(),
            ComputeTarget {
                input,
                output: id.to_owned(),
                format: TextureFormat::Rgba16Float,
            },
        ));
    });
}

fn photo() -> TextureSource {
    TextureSource::Media {
        id: "media:photo".to_owned(),
        asset: "photo".to_owned(),
        video: None,
        time: None,
    }
}

/// A graph sampling a UV texture, and the id of that texture: the pass that draws it is compute.
fn sampled_uv(input: TextureSource) -> (TestGraph, String, String) {
    let mut g = TestGraph::new();
    let uv = g.add("uv");
    let sample = g.add("sample-texture");
    let out = g.output();
    g.link((&uv, "uv"), (&sample, "texture"));
    g.link((&sample, "color"), (&out, "color"));
    let id = format!("render:{uv}:uv");
    invert_into(&id, input);
    (g, id, sample)
}

#[test]
fn a_compute_pass_is_a_compute_program_naga_validates() {
    let program = ComputeTarget {
        input: photo(),
        output: "inverted".to_owned(),
        format: TextureFormat::Rgba16Float,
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
    let (g, id, _) = sampled_uv(photo());
    let plan = g.program().plan;
    let passes = plan.flat_passes();
    assert_eq!(passes.len(), 2);
    assert_eq!(passes[0].writes, std::slice::from_ref(&id));
    assert!(passes[0].program.compute().is_some());
    assert_eq!(passes[0].reads, ["media:photo".to_owned()]);
    assert_eq!(passes[1].writes, [PLAN_TARGET.to_owned()]);
    assert_eq!(passes[1].reads, [id]);
    assert!(passes[1].program.render().is_some());
}

#[test]
fn a_pass_that_samples_what_it_writes_is_refused() {
    let (g, id, _) = sampled_uv(photo());
    COMPUTE_TEST_TARGETS.with_borrow_mut(|targets| targets.clear());
    invert_into(
        &id,
        TextureSource::Media {
            id: id.clone(),
            asset: "photo".to_owned(),
            video: None,
            time: None,
        },
    );
    let error = g
        .model
        .generate()
        .expect_err("a pass writing and sampling a texture doesn't plan");
    assert!(
        matches!(&error, CodegenError::Unsupported(message) if message.contains("can't sample")),
        "{error:?}"
    );
}

#[test]
fn an_unchanged_compute_pass_is_reused_by_a_later_plan() {
    let (mut g, _, sample) = sampled_uv(photo());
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
