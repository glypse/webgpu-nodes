//! The group-text language server: `wgn-lsp` speaks LSP over stdio. The analysis is
//! `group_text`'s; this crate is the transport and the conversion to LSP's types.

pub mod convert;
pub mod server;
