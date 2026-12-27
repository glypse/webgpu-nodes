//! Each shipped group builds with every type its builder is asked answered by a model
//! brought up to date a node at a time, and checked against one made from nothing: the
//! builder panics at the first answer that differs.

use std::path::Path;

#[test]
fn every_shipped_group_types_the_same_incrementally() {
    group_builder::verify_types_from_nothing(true);
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../stdlib/groups");
    let mut built = 0;
    for family in std::fs::read_dir(&root).expect("the groups folder") {
        for file in std::fs::read_dir(family.expect("a family").path()).expect("a family folder") {
            let path = file.expect("a file").path();
            if path.extension().is_some_and(|e| e == "wgn") {
                let text = std::fs::read_to_string(&path).expect("a source");
                if let Err(errors) = group_text::build(&text) {
                    panic!("{} doesn't build: {errors:?}", path.display());
                }
                built += 1;
            }
        }
    }
    group_builder::verify_types_from_nothing(false);
    assert!(built > 100, "only {built} sources found");
}
