//! Zed's group text extension: it starts `wgn-lsp`, the language server built from
//! `packages/core/crates/group-text-lsp`.

use zed_extension_api::{
    self as zed, LanguageServerId, LanguageServerInstallationStatus as Status, Os, Result,
};

const CORE: &str = "packages/core";
const SERVER_MANIFEST: &str = "packages/core/crates/group-text-lsp/Cargo.toml";

struct GroupTextExtension;

impl zed::Extension for GroupTextExtension {
    fn new() -> Self {
        Self
    }

    fn language_server_command(
        &mut self,
        language_server_id: &LanguageServerId,
        worktree: &zed::Worktree,
    ) -> Result<zed::Command> {
        let windows = matches!(zed::current_platform().0, Os::Windows);
        if !windows && worktree.read_text_file(SERVER_MANIFEST).is_ok() {
            return from_source(language_server_id, worktree);
        }
        let command = worktree.which("wgn-lsp").ok_or_else(|| {
            "wgn-lsp isn't on the PATH; install it with `cargo install --path crates/group-text-lsp` in webgpu-nodes' packages/core".to_string()
        })?;
        Ok(zed::Command {
            command,
            args: Vec::new(),
            env: worktree.shell_env(),
        })
    }
}

/// The server of the webgpu-nodes checkout that's open, built first so it always matches the source.
fn from_source(id: &LanguageServerId, worktree: &zed::Worktree) -> Result<zed::Command> {
    // Built here, then started as the binary built: Zed gives up on a server that takes two
    // minutes to answer, and `cargo run` builds again whenever a source changed in between,
    // or waits for another build to let go of the target directory.
    zed::set_language_server_installation_status(id, &Status::Downloading);
    let built = shell(
        "cargo build --quiet --release --package group-text-lsp --bin wgn-lsp",
        worktree,
    )
    .output()?;
    if built.status != Some(0) {
        return Err(format!(
            "building wgn-lsp failed:\n{}",
            String::from_utf8_lossy(&built.stderr)
        ));
    }
    zed::set_language_server_installation_status(id, &Status::None);
    Ok(shell(
        "exec \"${CARGO_TARGET_DIR:-target}/release/wgn-lsp\"",
        worktree,
    ))
}

/// `command` run in the checkout's `packages/core`.
fn shell(command: &str, worktree: &zed::Worktree) -> zed::Command {
    // rustup picks the pinned toolchain from the working directory, which a command can't set.
    let script = format!("cd \"$0/{CORE}\" && {command}");
    zed::Command {
        command: "/bin/sh".to_string(),
        args: vec!["-c".to_string(), script, worktree.root_path()],
        env: worktree.shell_env(),
    }
}

zed::register_extension!(GroupTextExtension);
