//! Accepted spellings build to the group their canonical forms build to, print
//! in canonical form, and each carry a note naming that form.

use group_text::build;
use shader_graph::graph::GroupEntry;
use shader_graph::graph::group_text::GroupMeta;
use shader_graph::graph::group_text::group_as_text;
use shader_graph::library;

const CANONICAL: &str = "group forms \"Forms\" {\n  in v: vec4f\n  @min(0) in r: i32 = 2\n  in radius: f32 \"Radius\" = 1\n  out rgb = v.xyz\n  out a = v.w\n  out late: f32 = radius\n}\n";

const ACCEPTED: &str = "group forms \"Forms\" {\n  in v: vec4f\n  in r: i32 = 2 @min(0)\n  in radius: f32 = 1 \"Radius\"\n  out rgb = v.rgb\n  out a = v.a\n  out late: f32\n  late = radius\n}\n";

fn entry_of(source: &str) -> GroupEntry {
    match build(source) {
        Ok(built) => built.entries.into_iter().next().expect("a group"),
        Err(errors) => {
            let lines: Vec<String> = errors.iter().map(ToString::to_string).collect();
            panic!("errors:\n{}", lines.join("\n"))
        }
    }
}

fn printed(entry: &GroupEntry) -> String {
    let bare = entry.id.split('@').next().unwrap_or(&entry.id);
    let meta = GroupMeta {
        id: bare,
        label: &entry.label,
        category: &entry.category,
        aliases: &entry.aliases,
        section: &entry.section,
        search_section: entry.search_section.as_deref(),
    };
    group_as_text(
        &meta,
        &entry.definition,
        &|r: &str| library::entry_for_ref(r).map(|e| e.definition().as_ref()),
        Default::default(),
        &[],
    )
    .expect("the group prints")
}

#[test]
fn accepted_spellings_build_and_print_as_their_canonical_forms() {
    let canonical = entry_of(CANONICAL);
    let accepted = entry_of(ACCEPTED);
    assert_eq!(printed(&accepted), printed(&canonical));
    assert_eq!(accepted.definition, canonical.definition);
}

#[test]
fn each_accepted_spelling_gives_a_note_naming_its_canonical_form() {
    let built = build(ACCEPTED).expect("the accepted text builds");
    let notes: Vec<String> = built.notes.iter().map(ToString::to_string).collect();
    assert_eq!(
        notes,
        vec![
            "3:17 note: attributes go before the statement, not after it; write `@min(0) in r: i32 = 2`".to_owned(),
            "4:22 note: the label comes before the default; write `in radius: f32 \"Radius\" = 1`".to_owned(),
            "5:15 note: .rgb is .xyz; the editor names a vector's components x, y, z and w".to_owned(),
            "6:13 note: .a is .w; the editor names a vector's components x, y, z and w".to_owned(),
            "8:3 note: \"late\" is given its value after its declaration; write `out late: f32 = …` on the declaring line".to_owned(),
        ]
    );
}
