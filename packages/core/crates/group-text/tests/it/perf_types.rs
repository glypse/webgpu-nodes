//! Timings of the type questions a group's build and the link menu ask. Ignored by default;
//! run with `cargo test --release -p group-text --test it perf_types:: -- --ignored --nocapture --test-threads=1`.

use std::path::{Path, PathBuf};
use std::time::Instant;

use shader_graph::catalog::{Pending, add_menu_entries, connectable_entries};
use shader_graph::graph::{GraphModel, GraphProject, IdSource};
use shader_graph::library;

fn ms(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1000.0
}

fn sources() -> Vec<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../stdlib/groups");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&root)
        .expect("the groups folder")
        .flat_map(|family| std::fs::read_dir(family.expect("a family").path()).expect("a folder"))
        .map(|file| file.expect("a file").path())
        .filter(|path| path.extension().is_some_and(|e| e == "wgn"))
        .collect();
    files.sort();
    files
}

fn large_project() -> GraphProject {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../fixtures/perf/large.json");
    serde_json::from_str(&std::fs::read_to_string(path).expect("the fixture"))
        .expect("the fixture parses")
}

/// Building every shipped source, the slowest first.
#[test]
#[ignore = "timing, run in release with --nocapture"]
fn compile_timings() {
    let _ = library::entries();
    let mut rows = Vec::new();
    for path in sources() {
        let text = std::fs::read_to_string(&path).expect("a source");
        let _ = group_text::build(&text);
        let start = Instant::now();
        let _ = group_text::build(&text);
        let name = path
            .file_name()
            .expect("a name")
            .to_string_lossy()
            .into_owned();
        rows.push((ms(start), name, text.lines().count()));
    }
    let total: f64 = rows.iter().map(|row| row.0).sum();
    rows.sort_by(|a, b| b.0.total_cmp(&a.0));
    for (took, name, lines) in rows.iter().take(5) {
        println!("{name:<40} {lines:>5} lines {took:>8.1} ms");
    }
    println!("all {} sources: {total:.1} ms", rows.len());
}

/// The first opening of a link menu in a process, then the second model's, then steady.
#[test]
#[ignore = "timing, run in release with --nocapture"]
fn link_menu_timings() {
    let _ = library::entries();
    let model = GraphModel::with_ids(large_project(), IdSource::sequential());
    let second = GraphModel::with_ids(large_project(), IdSource::sequential());
    let node = model
        .root()
        .nodes()
        .iter()
        .find(|n| n.node_type == "add")
        .expect("an add node")
        .id
        .clone();
    let pending = Pending {
        node,
        handle: "out".into(),
        from_output: true,
    };
    for (name, model) in [("first model", &model), ("second model", &second)] {
        for round in 0..3 {
            let entries = add_menu_entries(model);
            let start = Instant::now();
            let found = connectable_entries(model, &entries, &pending);
            println!(
                "{name}, opening {round}: {:.1} ms ({} of {} entries)",
                ms(start),
                found.len(),
                entries.len()
            );
        }
    }
}

/// What the idle warm-up costs, a group at a time, and the first opening after it.
#[test]
#[ignore = "timing, run in release with --nocapture"]
fn link_menu_after_warming() {
    let _ = library::entries();
    let model = GraphModel::with_ids(large_project(), IdSource::sequential());
    let (mut next, mut slowest) = (0, 0.0_f64);
    let all = Instant::now();
    loop {
        let start = Instant::now();
        let reached = shader_graph::catalog::warm_library_types(&model, next, 1);
        slowest = slowest.max(ms(start));
        if reached == next {
            break;
        }
        next = reached;
    }
    println!(
        "warming {next} groups: {:.1} ms, slowest group {slowest:.2} ms",
        ms(all)
    );
    let node = model
        .root()
        .nodes()
        .iter()
        .find(|n| n.node_type == "add")
        .expect("an add node")
        .id
        .clone();
    let pending = Pending {
        node,
        handle: "out".into(),
        from_output: true,
    };
    let entries = add_menu_entries(&model);
    let start = Instant::now();
    let found = connectable_entries(&model, &entries, &pending);
    println!(
        "first opening after warming: {:.1} ms ({} entries)",
        ms(start),
        found.len()
    );
}
