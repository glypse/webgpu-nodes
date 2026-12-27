//! Building group text into groups: several groups in one text, groups that call
//! the groups of earlier files, and the errors and notes a build reports.

use group_text::{Code, build, build_after};
use shader_graph::graph::GroupEntry;

const SUM: &str = "group my-total \"My Total\" {\n  in vector: vec3f\n  out sum = vector.x + vector.y + vector.z\n}\n";

fn build_ok(source: &str) -> group_text::Built {
    build(source).unwrap_or_else(|errors| {
        let lines: Vec<String> = errors.iter().map(ToString::to_string).collect();
        panic!("errors:\n{}", lines.join("\n"))
    })
}

#[test]
fn each_group_in_a_text_builds_an_entry_with_a_versioned_ref() {
    let source = format!(
        "{SUM}\ngroup double-sum \"Double Sum\" {{\n  in vector: vec3f\n  out twice = my_total(vector) * 2\n}}\n"
    );
    let built = build_ok(&source);
    let ids: Vec<&str> = built.entries.iter().map(|e| e.id.as_str()).collect();
    assert_eq!(ids.len(), 2);
    assert!(ids[0].starts_with("my-total@"), "{ids:?}");
    assert!(ids[1].starts_with("double-sum@"), "{ids:?}");
}

#[test]
fn a_group_calls_one_of_an_earlier_file_by_its_bare_name() {
    let earlier = build_ok(SUM).entries;
    let calling = "group double-sum \"Double Sum\" {\n  in vector: vec3f\n  out twice = my_total(vector) * 2\n}\n";
    let built = build_after(calling, &earlier).unwrap_or_else(|errors| {
        panic!(
            "{:?}",
            errors.iter().map(ToString::to_string).collect::<Vec<_>>()
        )
    });
    assert_eq!(built.entries.len(), 1);
    assert!(built.entries[0].id.starts_with("double-sum@"));
}

#[test]
fn without_the_earlier_file_the_call_is_an_unknown_node() {
    let calling = "group double-sum \"Double Sum\" {\n  in vector: vec3f\n  out twice = my_total(vector) * 2\n}\n";
    let errors = build(calling).expect_err("the group is not known here");
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].code, Code::UnknownNode);
    assert_eq!((errors[0].line, errors[0].column), (3, 15));
}

#[test]
fn every_error_is_reported_with_its_position() {
    let source = "group broken \"Broken\" {\n  in x: f32\n  out y = bogus_node(x)\n  out z = other_bogus(x)\n}\n";
    let errors = build(source).expect_err("two unknown nodes");
    let at: Vec<(u32, Code)> = errors.iter().map(|e| (e.line, e.code)).collect();
    assert_eq!(at, vec![(3, Code::UnknownNode), (4, Code::UnknownNode)]);
}

#[test]
fn an_accepted_spelling_builds_and_carries_a_note() {
    let source = "group swizzle \"Swizzle\" {\n  in v: vec4f\n  out rgb = v.rgb\n}\n";
    let built = build_ok(source);
    assert_eq!(built.entries.len(), 1);
    assert_eq!(built.notes.len(), 1);
    assert_eq!(built.notes[0].line, 3);
}

#[test]
fn an_entry_round_trips_through_json() {
    let entries = build_ok(SUM).entries;
    let json = serde_json::to_string(&entries).expect("entries serialise");
    let back: Vec<GroupEntry> = serde_json::from_str(&json).expect("entries parse");
    assert_eq!(back, entries);
}
