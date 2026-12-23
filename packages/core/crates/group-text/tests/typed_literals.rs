//! A literal means what WGSL makes of it: a suffix or a constructor's type is
//! kept where nothing linked decides one, what can't be held exactly is an
//! error, and the printed text builds the same group again.

use group_text::build;
use group_text::edit::apply;
use serde_json::{Value, json};
use shader_graph::evaluate::{EvalOptions, evaluate_with};
use shader_graph::graph::queries::Query;
use shader_graph::graph::{GraphModel, GraphProject, IdSource};

fn model_with(source: &str) -> (GraphModel, Value) {
    let built = build(source).unwrap_or_else(|errors| {
        let lines: Vec<String> = errors.iter().map(ToString::to_string).collect();
        panic!("{}\n{source}", lines.join("\n"))
    });
    let entry = &built.entries[0];
    let definition = serde_json::to_value(&entry.definition).expect("serialises");
    let project = json!({
        "definitions": {
            "__root__": {
                "nodes": [{ "id": "grp", "type": "node-group", "data": {}, "position": { "x": 0, "y": 0 },
                            "group": { "definitionRef": entry.id, "locked": false } }],
                "edges": []
            },
            (entry.id.as_str()): definition
        }
    });
    let project = GraphProject::from_json(&project.to_string()).expect("a project");
    (
        GraphModel::with_ids(project, IdSource::sequential()),
        definition,
    )
}

/// The value of each output of the group, in the order it declares them.
fn outputs(source: &str) -> Vec<Vec<f64>> {
    let (model, definition) = model_with(source);
    definition["outputs"]
        .as_array()
        .expect("outputs")
        .iter()
        .map(|output| {
            let id = output["id"].as_str().expect("an id");
            evaluate_with(&model, "grp", id, &EvalOptions::default(), [0.5, 0.5])
                .unwrap_or_else(|e| panic!("{e:?}\n{source}"))
        })
        .collect()
}

/// The printed group, which must build the group `source` does.
fn printed(source: &str) -> String {
    let (model, definition) = model_with(source);
    let reference = build(source).expect("builds").entries[0].id.clone();
    let query: Query = serde_json::from_value(
        json!({ "kind": "groupAsText", "args": { "reference": reference } }),
    )
    .expect("parses");
    let answer: Value =
        serde_json::from_str(&model.query_text(&query).expect("answers")).expect("JSON");
    let text = answer["source"].as_str().expect("source").to_owned();
    let (_, again) = model_with(&text);
    if again != definition {
        std::fs::write(
            "/private/tmp/claude-501/scratch/a.json",
            serde_json::to_string_pretty(&definition).unwrap(),
        )
        .unwrap();
        std::fs::write(
            "/private/tmp/claude-501/scratch/b.json",
            serde_json::to_string_pretty(&again).unwrap(),
        )
        .unwrap();
    }
    assert_eq!(again, definition, "{text}");
    text
}

fn errors(source: &str) -> Vec<(u32, u32, String)> {
    match build(source) {
        Ok(_) => Vec::new(),
        Err(errors) => errors
            .into_iter()
            .map(|e| (e.line, e.column, e.message))
            .collect(),
    }
}

const MAX: f64 = 4_294_967_295.0;

#[test]
fn a_suffix_decides_a_node_that_nothing_linked_does() {
    let source = "group a {
  in c: bool = true
  let y = 16777217u
  out a = select(0u, 2147483648u, c)
  out b = y
  out d = select(vec2u(0u, 4294967295u), vec2u(1, 2), select(false, false, c))
  out e = min(4294967295u, 4294967294u)
  out f = select(-5i, i32(-2147483648), c)
  out g = select(0u, select(1u, 4294967295u, c), c)
  out h = 1u << 31u
  out i = 4294967295u > 1u
  out j = [0u, 4294967295u][1]
  out k = u32(-1i)
}";
    let values = outputs(source);
    let expected = [
        vec![2_147_483_648.0],
        vec![16_777_217.0],
        vec![0.0, MAX],
        vec![MAX - 1.0],
        vec![-2_147_483_648.0],
        vec![MAX],
        vec![2_147_483_648.0],
        vec![1.0],
        vec![MAX],
        vec![MAX],
    ];
    for (index, (value, expected)) in values.iter().zip(&expected).enumerate() {
        assert_eq!(&value[..expected.len()], expected, "output {index}");
    }
    let text = printed(source);
    assert!(text.contains("select(0u, 2147483648u, c)"), "{text}");
    assert!(text.contains("let b = u32(16777217)"), "{text}");
}

#[test]
fn a_constructor_keeps_its_width_beside_a_narrower_link() {
    let source = "group a {
  in x: f32 = 0.5
  in c: bool = true
  let a = vec3f(0.3) + x
  out a = a.z
  out b = select(vec3f(0), vec3f(1, 2, 3), c).y
  out d = mix(vec3f(0), vec3f(1, 2, 4), x).z
  out e = max(x, vec4f(2)).w
  out f = select(vec2i(0), vec2i(-1, -2), c)
  out g = vec4f(0.25)
}";
    let values = outputs(source);
    assert!((values[0][0] - 0.8).abs() < 1e-6, "{:?}", values[0]);
    assert_eq!(values[1][0], 2.0);
    assert_eq!(values[2][0], 2.0);
    assert_eq!(values[3][0], 2.0);
    assert_eq!(&values[4][..2], [-1.0, -2.0]);
    assert_eq!(&values[5][..4], [0.25; 4]);
    let text = printed(source);
    assert!(text.contains("vec3f(0.3) + x"), "{text}");
}

#[test]
fn a_match_and_a_zone_state_keep_their_literals_type() {
    let source = "group a {
  in mode: enum { a, b, c } = b
  out r = match mode { a => 1u, b => 4294967295u, _ => 0u }
  repeat 2 as i {
    state n: u32 = 4294967000u
    n += 100u
  }
  out n = n
}";
    let values = outputs(source);
    assert_eq!(values[0][0], MAX);
    assert_eq!(values[1][0], 4_294_967_200.0);
    printed(source);
}

#[test]
fn unsuffixed_integers_take_the_type_of_what_they_meet() {
    let source = "group a {
  in i: i32 = 3
  in u: u32 = 3
  in f: f32 = 3
  out a = i * 2
  out b = u + 4294967290
  out c = f / 2
}";
    let values = outputs(source);
    assert_eq!(
        (values[0][0], values[1][0], values[2][0]),
        (6.0, 4_294_967_293.0, 1.5)
    );
    assert!(printed(source).contains("out a = i * 2\n"));
}

#[test]
fn what_cant_be_held_exactly_is_an_error_at_it() {
    let cases = [
        ("out a = 1u + 4294967295u", 2, "doesn't fit in u32"),
        ("out a = 0u - 1u", 2, "doesn't fit in u32"),
        ("out a = 4294967296u", 2, "doesn't fit in u32"),
        ("out a = -2147483647i - 2i", 2, "doesn't fit in i32"),
        ("out a = 1u / 0u", 2, "divided by zero"),
        ("out a = 1 % 0", 2, "divided by zero"),
        ("out a = -1u", 2, "can't be negated"),
        ("out a = 1u + 1i", 2, "don't mix"),
        ("out a = select(0u, 1i, true)", 2, "don't mix"),
        (
            "out a = select(0, 16777217, true)",
            2,
            "can't be held exactly in f32",
        ),
        ("out a: f32 = 16777217u", 2, "can't be held exactly in f32"),
        (
            "in x: i32\n  out a = x + 4000000000u",
            3,
            "doesn't fit in i32",
        ),
        ("in x: u32\n  out a = x * 2.5", 3, "doesn't fit in u32"),
        (
            "in x: i32\n  out a = select(x, 4294967295u, true)",
            3,
            "doesn't fit in i32",
        ),
    ];
    for (body, line, message) in cases {
        let found = errors(&format!("group a {{\n  {body}\n}}"));
        assert!(
            matches!(found.as_slice(), [(at, _, text)] if *at == line && text.contains(message)),
            "{body}: {found:?}"
        );
    }
}

#[test]
fn an_edit_gives_a_socket_the_type_it_writes() {
    let (mut model, _) = model_with("group a { out a = 0 }");
    for text in [
        "let k = 16777217u\nlet s = select(0.0, 1.0, time().seconds > 1.0)",
        "s.false = 4294967295u",
    ] {
        apply(text, &mut model, &[]).unwrap_or_else(|e| panic!("{e:?}"));
    }
    let project: Value = serde_json::from_str(
        &shader_graph::graph::queries::project_json_text(&model).expect("saves"),
    )
    .expect("JSON");
    let constants: Vec<&Value> = project["definitions"]["__root__"]["nodes"]
        .as_array()
        .expect("nodes")
        .iter()
        .filter(|n| n["data"]["types"]["declare"] == "u32")
        .collect();
    assert_eq!(constants.len(), 2, "{project}");
}

#[test]
fn every_literal_keeps_its_type_where_bare_text_would_change_it() {
    let source = "group a {
  in slot: i32 = 1
  in w: vec2i
  in mode: enum { a, b } = a
  let winner = w + 1
  out a = winner + [vec2i(-1, 0), vec2i(1, 0)][slot]
  out b = [vec3u(1, 2, 3), vec3u(4, 5, 6)][slot]
  out c = match mode { a => vec2i(-1, 2), _ => vec2i(3) }
  out d = select(vec2i(1, 2), vec2i(3, 4), slot > 0)
  out e = vec2i(1, 2) << vec2u(1, 1)
  out f = match width(winner) { 1 => 0.5, 2 => vec2i(1, 2), 3 | 4 => 4u }
  repeat 2 as i {
    state n: vec2i = vec2i(5, 6)
    n += vec2i(1, -1)
  }
  out n = n
}";
    printed(source);
}

#[test]
fn an_index_bound_before_its_cases_stays_before_them() {
    let source = "group a {
  in x: f32 = 0.5
  in kept: vec4f
  let found = u32(x > 0.000001)
  out a = [kept, vec4f(x, x, x, 1)][found]
}";
    let text = printed(source);
    assert!(text.contains("= u32(x > 0.000001)"), "{text}");
}
