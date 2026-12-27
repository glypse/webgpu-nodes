//! The committed TypeScript reader of the command list is the one generated from `commands.rs`.
//! The formatter reflows the committed file, so the comparison ignores whitespace, commas and
//! semicolons; every other difference fails.

use std::path::PathBuf;

fn tokens(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_whitespace() && *c != ',' && *c != ';')
        .collect()
}

#[test]
fn typescript_reader_is_current() {
    let path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../player/src/generated/commands.ts");
    let text = player_core::generate::typescript_reader();
    if std::env::var_os("UPDATE_GENERATED").is_some() {
        std::fs::create_dir_all(path.parent().expect("a folder")).expect("the folder is made");
        std::fs::write(&path, &text).expect("the reader is written");
        return;
    }
    let committed = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(
        tokens(&committed) == tokens(&text),
        "{} differs from the generated reader; run UPDATE_GENERATED=1 cargo test -p player-core, then bun fmt",
        path.display()
    );
}

#[test]
fn typescript_colour_is_current() {
    let path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../player/src/generated/colour.ts");
    let text = player_core::generate::typescript_colour();
    if std::env::var_os("UPDATE_GENERATED").is_some() {
        std::fs::create_dir_all(path.parent().expect("a folder")).expect("the folder is made");
        std::fs::write(&path, &text).expect("the colour constants are written");
        return;
    }
    let committed = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(
        tokens(&committed) == tokens(&text),
        "{} differs from the generated colour constants; run UPDATE_GENERATED=1 cargo test -p player-core, then bun fmt",
        path.display()
    );
}
