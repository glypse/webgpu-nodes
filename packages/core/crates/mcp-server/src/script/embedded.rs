//! The facade's TypeScript, compiled into the server. A script loads these
//! modules through the host's loader, and each is stripped of its types when
//! it's loaded. The test below checks the list against `src/groups/`, so a new
//! file there can't be left out.

/// The name scripts import the facade under.
pub const FACADE: &str = "@webgpu-nodes/groups";
/// The facade's module, under the names the loader uses.
pub const FACADE_FILE: &str = "groups/facade.ts";
/// The module that hands the builder to the facade.
pub const BACKEND_FILE: &str = "groups/backend.ts";

/// Every module of the facade, by its path under `src/`.
pub const MODULES: &[(&str, &str)] = &[
    (
        "groups/backend.ts",
        include_str!("../../../../src/groups/backend.ts"),
    ),
    (
        "groups/define.ts",
        include_str!("../../../../src/groups/define.ts"),
    ),
    (
        "groups/facade.ts",
        include_str!("../../../../src/groups/facade.ts"),
    ),
    (
        "groups/types.ts",
        include_str!("../../../../src/groups/types.ts"),
    ),
    (
        "groups/values.ts",
        include_str!("../../../../src/groups/values.ts"),
    ),
];

/// The source of an embedded module, by its path.
pub fn source(path: &str) -> Option<&'static str> {
    MODULES
        .iter()
        .find(|(name, _)| *name == path)
        .map(|(_, source)| *source)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    /// The modules embedded are exactly the facade's files: every `.ts` in
    /// `src/groups` except the tests and the package's entry (`index.ts`, which
    /// is the WebAssembly-backed one).
    #[test]
    fn the_embedded_modules_are_the_facade_files() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../src/groups");
        let mut files: Vec<String> = std::fs::read_dir(&dir)
            .expect("src/groups exists")
            .map(|entry| entry.expect("a directory entry").file_name())
            .map(|name| name.to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".ts"))
            .filter(|name| !name.ends_with(".test.ts") && name != "index.ts")
            .map(|name| format!("groups/{name}"))
            .collect();
        files.sort();
        let mut embedded: Vec<String> =
            MODULES.iter().map(|(name, _)| (*name).to_owned()).collect();
        embedded.sort();
        assert_eq!(embedded, files, "add or remove the module in MODULES");
        for (name, text) in MODULES {
            let on_disk = std::fs::read_to_string(dir.join(name.trim_start_matches("groups/")))
                .expect("the file reads");
            assert_eq!(*text, on_disk, "{name} is embedded from its file");
        }
    }
}
