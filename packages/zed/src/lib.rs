//! Zed's group text extension: it starts `wgn-lsp`, the language server built from
//! `packages/core/crates/group-text-lsp`. The server must be on Zed's PATH.

use zed_extension_api::{self as zed, LanguageServerId, Result};

struct GroupTextExtension;

impl zed::Extension for GroupTextExtension {
    fn new() -> Self {
        Self
    }

    fn language_server_command(
        &mut self,
        _language_server_id: &LanguageServerId,
        worktree: &zed::Worktree,
    ) -> Result<zed::Command> {
        let command = worktree.which("wgn-lsp").ok_or_else(|| {
            "wgn-lsp isn't on the PATH; build it with `cargo build -p group-text-lsp` in packages/core and add its target directory to the PATH".to_string()
        })?;
        Ok(zed::Command {
            command,
            args: Vec::new(),
            env: Vec::new(),
        })
    }
}

zed::register_extension!(GroupTextExtension);
