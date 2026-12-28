//! A group whose nodes are stored in any order prints as text that builds the same
//! graph, as one edited by hand may be.

use std::sync::Arc;

use std::collections::HashMap;

use group_text::build;
use serde_json::json;
use shader_graph::graph::GraphDocument;
use shader_graph::graph::group_text::{GroupMeta, group_as_text};
use shader_graph::library;

const GROUPS: &[(&str, &str)] = &[
    (
        "compute",
        r#"group g "G" {
  in count: i32 = 40
  let blocks = (count + 255) / 256
  compute @domain(px(256, 16 * blocks)) as cell {
    @length(count) state made: buffer<u32>
    @length(16 * blocks) @mode(add) state counts: buffer<u32>
    let i = cell.texel.x + cell.texel.y * 256u
    made[i] = i
    counts[i / 16u] = 1u
  }
  out color = vec4f(f32(read_buffer(made, 0u) + read_buffer(counts, 0u)))
}
"#,
    ),
    (
        "loops",
        r#"group g "G" {
  in steps: i32 = 3
  in seed: f32 = 1
  let start = seed * 2
  let doubled = steps * 2
  repeat doubled as i {
    state sum: f32 = start + 1
    let step = f32(i) * seed
    sum = sum + step
  }
  passes steps as k {
    @size(px(4, steps)) state image: texture = vec4f(start)
    image = image * 0.5
  }
  out total = sum + load_texel(image, vec2i(0), 0).x
}
"#,
    ),
    (
        "simulation",
        r#"group g "G" {
  in rate: f32 = 1
  let initial = rate * 0.5
  let width = 8 * 2
  simulate as dt {
    @size(px(width, 16)) state level: texture = vec4f(initial)
    let grown = level + dt * rate
    level = grown
  }
  frame "Read" {
    let texel = load_texel(level, vec2i(0), 0)
    let brighter = texel * (1 + rate)
  }
  out color = brighter + texel
}
"#,
    ),
    (
        "nested",
        r#"group g "G" {
  in image: texture
  in half: f32 = 0.5
  let shrink = half * 1
  let outer = i32(half * 4)
  frame "Loop" {
    passes outer as k {
      @size(scale(shrink, like = image)) state small: texture = vec4f(shrink)
      let inner = outer + k
      repeat inner as i {
        state weight: f32 = shrink
        weight = weight * half
      }
      small = small * weight
    }
  }
  out color = load_texel(small, vec2i(0), 0)
}
"#,
    ),
];

/// The orders each group is tried in.
const ORDERS: u64 = 40;

fn printed(definition: &GraphDocument) -> Result<String, String> {
    let meta = GroupMeta {
        id: "g",
        label: "G",
        category: "custom",
        aliases: &[],
        section: &[],
        search_section: None,
    };
    let lookup = |r: &str| library::entry_for_ref(r).map(|e| e.definition().as_ref());
    group_as_text(&meta, definition, &lookup, HashMap::new(), &[])
}

fn built(source: &str) -> GraphDocument {
    let mut built = build(source).unwrap_or_else(|errors| panic!("{errors:?}\n{source}"));
    Arc::unwrap_or_clone(built.entries.pop().expect("a group").definition)
}

/// `definition` with its stored nodes in the order `seed` gives.
fn shuffled(definition: &GraphDocument, seed: u64) -> GraphDocument {
    let mut value = serde_json::to_value(definition).expect("a definition serialises");
    let nodes = value["nodes"].as_array_mut().expect("nodes");
    let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    for i in (1..nodes.len()).rev() {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        nodes.swap(i, (state % (i as u64 + 1)) as usize);
    }
    serde_json::from_value(value).expect("the shuffled definition loads")
}

/// `value` with every object's keys in sorted order.
fn sorted_keys(value: &serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::Object(fields) => {
            let sorted: std::collections::BTreeMap<&String, serde_json::Value> =
                fields.iter().map(|(k, v)| (k, sorted_keys(v))).collect();
            sorted
                .into_iter()
                .map(|(k, v)| (k.clone(), v))
                .collect::<serde_json::Map<String, serde_json::Value>>()
                .into()
        }
        serde_json::Value::Array(items) => items.iter().map(sorted_keys).collect::<Vec<_>>().into(),
        other => other.clone(),
    }
}

/// What a graph is apart from its ids, positions and order: each node's description,
/// refined by the descriptions of what it's linked to, sorted.
fn graph_of(definition: &GraphDocument) -> Vec<String> {
    let value = serde_json::to_value(definition).expect("a definition serialises");
    let nodes = value["nodes"].as_array().expect("nodes");
    let edges = value["edges"].as_array().expect("edges");
    // A zone's items are named by ids of the order they were made in.
    // Longer ids first, so an id that is part of another is never replaced inside it.
    let mut items: Vec<(&str, &str)> = nodes
        .iter()
        .flat_map(|n| n["data"]["items"].as_array().into_iter().flatten())
        .map(|item| {
            (
                item["id"].as_str().unwrap(),
                item["label"].as_str().unwrap(),
            )
        })
        .collect();
    items.sort_by(|a, b| b.0.len().cmp(&a.0.len()).then(a.0.cmp(b.0)));
    let named = |text: String| {
        items
            .iter()
            .fold(text, |text, (id, label)| text.replace(id, label))
    };
    let mut described: HashMap<&str, u64> = HashMap::new();
    let mut base: HashMap<&str, String> = HashMap::new();
    for node in nodes {
        let mut data = node["data"].clone();
        if let Some(data) = data.as_object_mut() {
            data.remove("pairedOutput");
        }
        // Keys sorted after the naming, so they order by their labels.
        let text = named(json!([node["type"], data, node["group"]]).to_string());
        let parsed: serde_json::Value = serde_json::from_str(&text).expect("named JSON");
        base.insert(
            node["id"].as_str().unwrap(),
            sorted_keys(&parsed).to_string(),
        );
    }
    let hash = |text: &str| {
        text.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
        })
    };
    for (id, text) in &base {
        described.insert(id, hash(text));
    }
    let frames: Vec<(&str, &str)> = nodes
        .iter()
        .filter_map(|n| Some((n["id"].as_str()?, n["frame"].as_str()?)))
        .collect();
    for _ in 0..nodes.len() {
        described = described
            .iter()
            .map(|(id, own)| {
                let mut links: Vec<String> = edges
                    .iter()
                    .filter_map(|e| {
                        let (source, target) = (e["source"].as_str()?, e["target"].as_str()?);
                        let handles = format!("{}>{}", e["sourceHandle"], e["targetHandle"]);
                        if source == *id {
                            Some(named(format!("to {handles} {}", described[target])))
                        } else if target == *id {
                            Some(named(format!("from {handles} {}", described[source])))
                        } else {
                            None
                        }
                    })
                    .chain(
                        frames
                            .iter()
                            .filter(|(node, _)| node == id)
                            .map(|(_, f)| format!("in {}", described[f])),
                    )
                    .collect();
                links.sort();
                (*id, hash(&format!("{own} {links:?}")))
            })
            .collect();
    }
    let mut graph: Vec<String> = base
        .iter()
        .map(|(id, text)| format!("{text} {}", described[id]))
        .collect();
    graph.sort();
    graph
}

#[test]
fn a_group_prints_back_whatever_order_its_nodes_are_stored_in() {
    let mut failures = Vec::new();
    for (name, source) in GROUPS {
        let definition = built(source);
        let expected = graph_of(&definition);
        for seed in 1..=ORDERS {
            let text = match printed(&shuffled(&definition, seed)) {
                Ok(text) => text,
                Err(message) => {
                    failures.push(format!("{name}, order {seed}: {message}"));
                    break;
                }
            };
            let again = match build(&text) {
                Ok(mut built) => built.entries.pop().expect("a group").definition,
                Err(errors) => {
                    failures.push(format!("{name}, order {seed}: {errors:?}\n{text}"));
                    break;
                }
            };
            let got = graph_of(&again);
            if got != expected {
                let missing: Vec<&String> = expected.iter().filter(|n| !got.contains(n)).collect();
                let added: Vec<&String> = got.iter().filter(|n| !expected.contains(n)).collect();
                failures.push(format!(
                    "{name}, order {seed}: another graph\n{missing:#?}\n{added:#?}\n{text}"
                ));
                break;
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}
