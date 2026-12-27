//! A vector literal next to a linked operand keeps all its components: each operator
//! and side, for f32, i32 and u32 operands of 2 to 4 components, evaluated on the CPU.

use group_text::build;
use serde_json::json;
use shader_graph::evaluate::{EvalOptions, evaluate_with};
use shader_graph::graph::{GraphModel, GraphProject, IdSource};

const LITERAL: [f64; 4] = [7.0, 9.0, 3.0, 5.0];

/// The linked operand's element for component `c` at pixel (x, y), as the group text
/// writes it and as the CPU reads it.
fn element(kind: char, c: usize, x: f64, y: f64) -> f64 {
    let (v, scale) = match c {
        0 => (x, 16.0),
        1 => (y, 16.0),
        2 => (x, 4.0),
        _ => (y, 2.0),
    };
    let v = v * scale;
    if kind == 'f' { v } else { v.trunc() }
}

fn element_text(kind: char, c: usize) -> String {
    let (axis, scale) = match c {
        0 => ("p.x", "16.0"),
        1 => ("p.y", "16.0"),
        2 => ("p.x", "4.0"),
        _ => ("p.y", "2.0"),
    };
    match kind {
        'f' => format!("{axis} * {scale}"),
        k => format!("{k}32({axis} * {scale})"),
    }
}

fn type_name(kind: char, n: usize) -> String {
    if n == 1 {
        return match kind {
            'f' => "f32".to_owned(),
            'i' => "i32".to_owned(),
            _ => "u32".to_owned(),
        };
    }
    format!("vec{n}{kind}")
}

fn literal_text(kind: char, n: usize) -> String {
    let parts: Vec<String> = LITERAL[..n]
        .iter()
        .map(|v| match kind {
            'f' => format!("{v:.1}"),
            _ => format!("{}", *v as u32),
        })
        .collect();
    format!("{}({})", type_name(kind, n), parts.join(", "))
}

/// The expected components of `a op L` (or `L op a` when `literal_left`).
fn expected(op: &str, literal_left: bool, a: &[f64], kind: char) -> Vec<f64> {
    a.iter()
        .zip(LITERAL)
        .map(|(&av, lv)| {
            let (l, r) = if literal_left { (lv, av) } else { (av, lv) };
            match op {
                "+" => l + r,
                "*" => l * r,
                "min" => l.min(r),
                "max" => l.max(r),
                "-" => l - r,
                "/" if kind == 'f' => l / r,
                "/" => (l / r).trunc(),
                _ => unreachable!("{op}"),
            }
        })
        .collect()
}

fn expression(op: &str, literal_left: bool, lit: &str) -> String {
    let (l, r) = if literal_left { (lit, "a") } else { ("a", lit) };
    match op {
        "min" | "max" => format!("{op}({l}, {r})"),
        _ => format!("{l} {op} {r}"),
    }
}

/// The group: `a` is the linked operand; `r` is the operation's result, and `color`
/// shows its first four components.
fn group_text(kind: char, n: usize, op: &str, literal_left: bool) -> String {
    let elements: Vec<String> = (0..n).map(|c| element_text(kind, c)).collect();
    let lit = literal_text(kind, n);
    let ty = type_name(kind, n);
    let shown: Vec<String> = (0..4)
        .map(|c| {
            if c < n {
                format!("f32(r.{})", ["x", "y", "z", "w"][c])
            } else {
                if c == 3 {
                    "1.0".to_owned()
                } else {
                    "0.0".to_owned()
                }
            }
        })
        .collect();
    format!(
        "group lit \"Lit\" {{\n  in p: vec2f\n  let a = {ty}({})\n  let r = {}\n  out color = vec4f({})\n}}\n",
        elements.join(", "),
        expression(op, literal_left, &lit),
        shown.join(", ")
    )
}

/// The model and the id of the group's output, which the evaluator reads by.
fn model_of(source: &str) -> (GraphModel, String) {
    let built = build(source).unwrap_or_else(|errors| {
        let lines: Vec<String> = errors.iter().map(ToString::to_string).collect();
        panic!("errors:\n{}", lines.join("\n"))
    });
    let definition = serde_json::to_value(&built.entries[0].definition).expect("serialises");
    let input = definition["inputs"][0]["id"]
        .as_str()
        .expect("input id")
        .to_owned();
    let output = definition["outputs"][0]["id"]
        .as_str()
        .expect("output id")
        .to_owned();
    let root = json!({
        "nodes": [
            { "id": "out", "type": "frag-output", "data": {}, "position": { "x": 0, "y": 0 } },
            { "id": "uv", "type": "uv", "data": {}, "position": { "x": 0, "y": 0 } },
            { "id": "grp", "type": "node-group", "data": {}, "position": { "x": 0, "y": 0 },
              "group": { "definitionRef": "lit", "locked": false } }
        ],
        "edges": [
            { "id": "0", "source": "uv", "target": "grp", "sourceHandle": "uv", "targetHandle": input },
            { "id": "1", "source": "grp", "target": "out", "sourceHandle": output, "targetHandle": "color" }
        ],
        "label": "Root", "locked": false, "inputs": [], "outputs": []
    });
    let text = json!({
        "definitions": { "__root__": root, "lit": definition },
        "settings": { "canvas": { "width": 4, "height": 4, "followPreview": false },
                      "timing": { "fps": 60, "realtime": true }, "colorSpace": "srgb" },
        "layout": {}, "assets": []
    });
    let project = GraphProject::from_json(&text.to_string()).unwrap_or_else(|e| panic!("{e:?}"));
    (
        GraphModel::with_ids(project, IdSource::sequential()),
        output,
    )
}

#[test]
fn a_literal_vector_keeps_its_components_with_any_operator_and_side() {
    let options = EvalOptions {
        resolution: [4.0, 4.0],
        ..EvalOptions::default()
    };
    let mut failures = Vec::new();
    for kind in ['f', 'i', 'u'] {
        for n in 2..=4 {
            for op in ["+", "*", "min", "max", "-", "/"] {
                if kind == 'u' && (op == "-" || op == "/") {
                    continue;
                }
                for literal_left in [false, true] {
                    let source = group_text(kind, n, op, literal_left);
                    let (model, output) = model_of(&source);
                    for y in 0..4 {
                        for x in 0..4 {
                            let (px, py) = ((f64::from(x) + 0.5) / 4.0, (f64::from(y) + 0.5) / 4.0);
                            let a: Vec<f64> = (0..n).map(|c| element(kind, c, px, py)).collect();
                            let want = expected(op, literal_left, &a, kind);
                            let value = evaluate_with(&model, "grp", &output, &options, [px, py])
                                .unwrap_or_else(|e| panic!("{source}\n{e:?}"));
                            let got = value;
                            // An integer divisor of zero is undefined in WGSL: nothing to compare there.
                            let undefined =
                                |c: usize| op == "/" && kind != 'f' && literal_left && a[c] == 0.0;
                            let differs = (0..n)
                                .filter(|&c| !undefined(c))
                                .any(|c| (got[c] - want[c]).abs() > 1e-5);
                            if differs {
                                failures.push(format!(
                                    "{kind} n={n} {op} literal_left={literal_left} at {x},{y}: got {:?}, want {want:?}\n{source}",
                                    &got[..n]
                                ));
                            }
                        }
                    }
                }
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} mismatches, first:\n{}",
        failures.len(),
        failures[0]
    );
}
