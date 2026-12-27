//! A bare name in an enum socket that's also bound: it's the variant, unless the
//! binding holds a number the socket can be linked to.

use group_text::edit::apply;
use group_text::{Analysis, build};
use serde_json::{Value, json};
use shader_graph::graph::queries::Query;
use shader_graph::graph::{GraphModel, GraphProject, GroupEntry, IdSource};

const PICK: &str = "group pick \"Pick\" {\n  in source: enum { luma, video, to_uint_value } \"Source\"\n  in amount: f32 = 1\n  out r = [amount, amount * 2][source]\n}\n";

/// `PICK` and a group calling it with `body`, both built.
fn built(body: &str) -> Vec<(String, Value)> {
    let text = format!("{PICK}group caller \"Caller\" {{\n  in image: texture\n{body}}}\n");
    let built = build(&text).unwrap_or_else(|errors| panic!("{errors:?}\n{text}"));
    definitions_of(built.entries)
}

/// Each entry's definition by id, `pick` first.
fn definitions_of(entries: Vec<GroupEntry>) -> Vec<(String, Value)> {
    let mut definitions: Vec<(String, Value)> = entries
        .iter()
        .map(|e| {
            let definition = serde_json::to_value(&e.definition).expect("serialises");
            (e.id.clone(), definition)
        })
        .collect();
    definitions.sort_by_key(|(id, _)| !id.starts_with("pick"));
    definitions
}

/// What the node of `node_type` in the caller takes at `input`: its stored value,
/// or `"link"`.
fn given(caller: &Value, node_type: &str, input: &str) -> Value {
    let node = caller["nodes"]
        .as_array()
        .expect("nodes")
        .iter()
        .find(|n| n["type"] == node_type)
        .unwrap_or_else(|| panic!("a {node_type} node in {caller:#}"));
    let linked = caller["edges"]
        .as_array()
        .expect("edges")
        .iter()
        .any(|e| e["target"] == node["id"] && e["targetHandle"] == input);
    if linked {
        json!("link")
    } else {
        node["data"]["values"][input].clone()
    }
}

type Taken = fn(&[(String, Value)]) -> Value;

fn compared(definitions: &[(String, Value)]) -> Value {
    given(&definitions[definitions.len() - 1].1, "compare", "b")
}

fn source_of(definitions: &[(String, Value)]) -> Value {
    let id = definitions[0].1["inputs"][0]["id"]
        .as_str()
        .expect("an input")
        .to_owned();
    given(&definitions[definitions.len() - 1].1, "node-group", &id)
}

fn printed(definitions: &[(String, Value)]) -> String {
    let caller = definitions[1].0.clone();
    let definitions: serde_json::Map<String, Value> = definitions
        .iter()
        .cloned()
        .chain([(
            "__root__".to_owned(),
            json!({ "nodes": [], "edges": [], "label": "Root", "locked": false, "inputs": [], "outputs": [] }),
        )])
        .collect();
    let project = json!({
        "definitions": definitions,
        "settings": { "canvas": { "width": 4, "height": 4, "followPreview": false },
                      "timing": { "fps": 60, "realtime": true }, "colorSpace": "srgb" },
        "layout": {}, "assets": []
    });
    let project = GraphProject::from_json(&project.to_string()).expect("a project");
    let model = GraphModel::with_ids(project, IdSource::sequential());
    let query: Query =
        serde_json::from_value(json!({ "kind": "groupAsText", "args": { "reference": caller } }))
            .expect("a query");
    let answer: Value =
        serde_json::from_str(&model.query_text(&query).expect("answers")).expect("JSON");
    answer["source"].as_str().expect("source").to_owned()
}

/// The printed caller builds nodes given what `taken` finds in the first build.
fn assert_reads_back(definitions: &[(String, Value)], taken: Taken) -> String {
    let text = printed(definitions);
    let again = build(&text).unwrap_or_else(|e| panic!("{e:?}\n{text}"));
    let again = definitions_of(again.entries);
    assert_eq!(taken(&again), taken(definitions), "{text}");
    text
}

#[test]
fn a_texture_bound_to_a_variants_name_leaves_the_variant() {
    let definitions = built(
        "  let video = render { out color = sample_texture(image).color }\n  out r = pick(source = video) + sample_texture(video.color, uv()).color.x\n",
    );
    assert_eq!(source_of(&definitions), json!(1.0));
    let text = assert_reads_back(&definitions, source_of);
    assert!(text.contains("video"), "{text}");
}

#[test]
fn a_vector_bound_to_a_variants_name_leaves_a_nodes_enum_the_variant() {
    let definitions =
        built("  let linear = uv()\n  out r = sample_texture(image, linear, linear).color\n");
    let caller = &definitions[definitions.len() - 1].1;
    assert_eq!(given(caller, "sample-texture", "uv"), json!("link"));
    assert_eq!(given(caller, "sample-texture", "interpolation"), json!(0.0));
}

#[test]
fn a_number_bound_to_a_variants_name_is_linked() {
    let definitions = built("  let video = u32(uv().x)\n  out r = pick(source = video)\n");
    assert_eq!(source_of(&definitions), json!("link"));
    assert_reads_back(&definitions, source_of);
}

#[test]
fn a_variant_prints_as_its_number_where_the_name_is_bound_to_one() {
    // The printer names the unnamed conversion after its type.
    let definitions = built("  let n = u32(uv().x)\n  out r = pick(source = 2) + f32(n)\n");
    assert_eq!(source_of(&definitions), json!(2.0));
    let text = assert_reads_back(&definitions, source_of);
    assert!(text.contains("let to_uint_value = "), "{text}");
    assert!(text.contains("pick(2)"), "{text}");

    let definitions = built("  in video: f32\n  out r = pick(source = 1) + video\n");
    assert_eq!(source_of(&definitions), json!(1.0));
    let text = assert_reads_back(&definitions, source_of);
    assert!(text.contains("pick(1)"), "{text}");
}

#[test]
fn a_comparison_and_a_match_read_the_variant_past_a_texture() {
    let definitions = built(
        "  in mode: enum { flat, video }\n  let video = render { out color = sample_texture(image).color }\n  let same = mode == video\n  let picked = match mode { video => 1.0, flat => 0.0 }\n  out r = picked + f32(same)\n",
    );
    assert_eq!(compared(&definitions), json!(1.0));
    assert_reads_back(&definitions, compared);
}

#[test]
fn go_to_definition_and_rename_leave_a_variant_alone() {
    let text = format!(
        "{PICK}group caller \"Caller\" {{\n  in image: texture\n  let video = render {{ out color = sample_texture(image).color }}\n  out r = pick(source = video) + sample_texture(video.color, uv()).color.x\n}}\n"
    );
    let analysis = Analysis::analyze(&text, &[]);
    let start = |needle: &str| {
        let line = text
            .lines()
            .position(|l| l.contains(needle))
            .expect("there");
        let column = text
            .lines()
            .nth(line)
            .expect("a line")
            .find(needle)
            .expect("there");
        (line as u32 + 1, (column + needle.len()) as u32 - 4)
    };
    let targets: Vec<bool> = [start("source = video"), start("sample_texture(video")]
        .into_iter()
        .map(|(line, column)| {
            let found = analysis
                .symbols()
                .refs
                .iter()
                .find(|r| r.span.start.line == line && r.span.start.column == column)
                .expect("a reference");
            found.target.is_some()
        })
        .collect();
    assert_eq!(targets, [false, true]);
}

#[test]
fn an_edit_reads_a_variant_past_a_texture_the_document_binds() {
    let project = json!({
        "definitions": { "__root__": {
            "nodes": [], "edges": [], "label": "Root", "locked": false, "inputs": [], "outputs": []
        } },
        "settings": { "canvas": { "width": 4, "height": 4, "followPreview": false },
                      "timing": { "fps": 60, "realtime": true }, "colorSpace": "srgb" },
        "layout": {}, "assets": []
    });
    let project = GraphProject::from_json(&project.to_string()).expect("a project");
    let mut model = GraphModel::with_ids(project, IdSource::sequential());
    let nodes = "let linear = render { out color = vec4f(uv(), 0.0, 1.0) }\nlet tap = sample_texture(linear.color, uv(), linear)\n";
    apply(nodes, &mut model, &[]).expect("applies");
    apply("tap.interpolation = linear\n", &mut model, &[]).unwrap_or_else(|e| panic!("{e:?}"));
}

#[test]
fn a_vector_bound_to_a_variants_name_leaves_a_comparison_the_variant() {
    for comparison in ["mode == offset", "offset == mode", "other == offset"] {
        let definitions = built(&format!(
            "  in mode: enum {{ plain, offset }}\n  let other = mode\n  let offset = vec2f(uv().x, 0.25)\n  out r = select(0.0, 1.0, {comparison}) + offset.x\n"
        ));
        assert_eq!(compared_side(&definitions), json!(1.0), "{comparison}");
    }
}

/// The stored side of the caller's comparison.
fn compared_side(definitions: &[(String, Value)]) -> Value {
    let caller = &definitions[definitions.len() - 1].1;
    let a = given(caller, "compare", "a");
    if a == json!("link") {
        given(caller, "compare", "b")
    } else {
        a
    }
}

#[test]
fn an_enum_compared_with_a_vector_is_refused() {
    for comparison in [
        "mode == vec2f(uv().x, 0.25)",
        "uv() != mode",
        "mode == position",
        "other < position",
        "flag == position",
    ] {
        let text = format!(
            "group g {{\n  in mode: enum {{ plain, offset }}\n  in flag: bool\n  let other = mode\n  let position = uv()\n  out r = select(0.0, 1.0, {comparison})\n}}\n"
        );
        let errors = build(&text).err().unwrap_or_else(|| panic!("{comparison}"));
        assert!(
            errors.iter().any(|e| e.to_string().contains("is an enum")),
            "{comparison}: {errors:?}"
        );
    }
}

#[test]
fn a_declared_name_is_what_callers_write_and_the_printer_prints() {
    let pick = "group pick {\n  in kind: enum { rgb \"sRGB\", stepped \"Levels\" } = stepped\n  out r = match kind { rgb => 0.25, stepped => 0.75 }\n}\n";
    let text = format!("{pick}group caller {{\n  out r = pick(kind = rgb)\n}}\n");
    let built = build(&text).unwrap_or_else(|errors| panic!("{errors:?}"));
    let definitions = definitions_of(built.entries);
    let variants = &definitions[0].1["inputs"][0]["variants"];
    assert_eq!(variants[0]["key"], json!("rgb"));
    assert_eq!(source_of(&definitions), json!(0.0));
    let printed = assert_reads_back(&definitions, source_of);
    assert!(printed.contains("rgb \"sRGB\""), "{printed}");
    assert!(printed.contains("pick(rgb)"), "{printed}");
    assert!(
        build(&format!(
            "{pick}group old {{\n  out r = pick(kind = srgb)\n}}\n"
        ))
        .is_err()
    );
}
