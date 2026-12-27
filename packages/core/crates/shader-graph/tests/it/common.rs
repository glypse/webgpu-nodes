use std::path::Path;

/// Formats generated files as the repository's formatter does, so exporting
/// leaves checked-in files unchanged. Without Bun they stay as written.
pub fn format(out: &Path) {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..");
    match std::process::Command::new("bun")
        .arg("fmt")
        .arg(out)
        .current_dir(&repo)
        .output()
    {
        Ok(output) => assert!(
            output.status.success(),
            "bun fmt failed: {}",
            String::from_utf8_lossy(&output.stderr)
        ),
        Err(error) => eprintln!("the generated files aren't formatted, as bun can't run: {error}"),
    }
}
