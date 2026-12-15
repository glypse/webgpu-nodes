//! Constant folding while generating: what is evaluated and written as a
//! literal, what is left to the shader, and what stays a uniform.

use crate::codegen::ShaderOptions;
use crate::graph::ROOT_ID;
use crate::testing::TestGraph;
use crate::types::WgslType;

/// The variable a node's output is bound to, as the generated WGSL names it.
fn var_of(node: &str) -> String {
    format!("v_{}", node.replace('-', "_"))
}

/// `sin(2)` through `negate`, into a Declare and the output: an all-literal chain.
fn literal_chain() -> (TestGraph, String, String) {
    let mut g = TestGraph::new();
    let sin = g.add("sin");
    g.set(&sin, "e", 2.0);
    let negate = g.add("negate");
    g.link((&sin, "result"), (&negate, "e"));
    let declare = g.add("declare");
    g.force_type(&declare, WgslType::Vec4f);
    let out = g.output();
    g.link((&negate, "result"), (&declare, "x"));
    g.link((&declare, "value"), (&out, "color"));
    (g, sin, negate)
}

#[test]
fn a_chain_of_literals_is_written_as_its_values() {
    let (g, sin, negate) = literal_chain();
    let wgsl = g.folded_wgsl();
    assert!(!wgsl.contains("sin("), "{wgsl}");
    assert!(
        wgsl.contains(&format!("let {} = f32(0.9092974", var_of(&sin))),
        "{wgsl}"
    );
    assert!(
        wgsl.contains(&format!("let {} = f32(-0.9092974", var_of(&negate))),
        "{wgsl}"
    );
    assert_eq!(g.eval(&negate, "result"), vec![-f64::from(2.0f32.sin())]);
}

#[test]
fn a_negative_zero_is_left_to_the_shader() {
    let mut g = TestGraph::new();
    let zero = g.add("sin");
    g.set(&zero, "e", 0.0);
    let negate = g.add("negate");
    g.link((&zero, "result"), (&negate, "e"));
    let declare = g.add("declare");
    g.force_type(&declare, WgslType::Vec4f);
    let out = g.output();
    g.link((&negate, "result"), (&declare, "x"));
    g.link((&declare, "value"), (&out, "color"));
    let wgsl = g.folded_wgsl();
    assert!(
        wgsl.contains(&format!("let {} = -(", var_of(&negate))),
        "{wgsl}"
    );
}

#[test]
fn a_non_finite_result_is_not_folded() {
    let mut g = TestGraph::new();
    let pow = g.add("pow");
    g.set(&pow, "e1", -2.0);
    g.set(&pow, "e2", 0.5);
    let declare = g.add("declare");
    g.force_type(&declare, WgslType::Vec4f);
    let out = g.output();
    g.link((&pow, "result"), (&declare, "x"));
    g.link((&declare, "value"), (&out, "color"));
    let wgsl = g.literal_program().program.code;
    assert!(wgsl.contains("pow("), "{wgsl}");
    assert!(g.eval(&pow, "result")[0].is_nan());
}

#[test]
fn an_i32_above_2_pow_24_folds_exactly() {
    let mut g = TestGraph::new();
    let sub = g.add("sub");
    g.force_type(&sub, WgslType::I32);
    g.set(&sub, "a", 16_777_217.0);
    g.set(&sub, "b", 0.0);
    let to_float = g.add("to-float");
    g.link((&sub, "result"), (&to_float, "e"));
    let declare = g.add("declare");
    g.force_type(&declare, WgslType::Vec4f);
    let out = g.output();
    g.link((&to_float, "result"), (&declare, "x"));
    g.link((&declare, "value"), (&out, "color"));
    let wgsl = g.folded_wgsl();
    assert!(
        wgsl.contains(&format!("let {} = i32(16777217);", var_of(&sub))),
        "{wgsl}"
    );
}

#[test]
fn a_uniform_input_stays_a_uniform() {
    let mut g = TestGraph::new();
    let sin = g.add("sin");
    g.set(&sin, "e", 2.0);
    let declare = g.add("declare");
    g.force_type(&declare, WgslType::Vec4f);
    let out = g.output();
    g.link((&sin, "result"), (&declare, "x"));
    g.link((&declare, "value"), (&out, "color"));
    let program = g
        .model
        .generate_with(&ShaderOptions {
            uniform_scopes: vec![ROOT_ID.to_owned()],
            no_hoisting: true,
            ..ShaderOptions::default()
        })
        .expect("generates");
    let code = &program.program.code;
    assert!(code.contains("sin("), "{code}");
    assert!(
        program
            .uniforms
            .iter()
            .any(|(_, value)| value.values == vec![2.0]),
        "the input is still a uniform holding 2"
    );
}

#[test]
fn a_literal_sibling_of_a_per_pixel_input_folds_and_the_per_pixel_node_does_not() {
    let mut g = TestGraph::new();
    let sin = g.add("sin");
    g.set(&sin, "e", 2.0);
    let pixel = g.per_pixel();
    let add = g.add("add");
    g.link((&sin, "result"), (&add, "operands"));
    g.link((&pixel, "value"), (&add, "operands"));
    let declare = g.add("declare");
    g.force_type(&declare, WgslType::Vec4f);
    let out = g.output();
    g.link((&add, "result"), (&declare, "x"));
    g.link((&declare, "value"), (&out, "color"));
    let wgsl = g.folded_wgsl();
    assert!(!wgsl.contains("sin("), "{wgsl}");
    assert!(
        wgsl.contains(&format!("let {} = f32(0.9092974", var_of(&sin))),
        "{wgsl}"
    );
    assert!(wgsl.contains(&format!("let {} = ", var_of(&add))), "{wgsl}");
}
