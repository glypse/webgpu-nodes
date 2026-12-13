//! Oxc in one module: strips the types of a script, lints it and formats it. The
//! code pane loads it as WebAssembly (the `wasm` feature); the MCP server links the
//! stripping natively, so both strip the same way.

pub mod strip;

#[cfg(feature = "format")]
pub mod format;
#[cfg(feature = "lint")]
pub mod lint;
#[cfg(feature = "wasm")]
pub mod wasm;

/// The one-based line of a byte offset in `source`.
pub(crate) fn line_of(source: &str, offset: u32) -> u32 {
    let end = usize::try_from(offset)
        .unwrap_or(usize::MAX)
        .min(source.len());
    let newlines = source.as_bytes()[..end]
        .iter()
        .filter(|b| **b == b'\n')
        .count();
    u32::try_from(newlines + 1).unwrap_or(u32::MAX)
}

/// The UTF-16 offset of a byte offset in `source`, which is how the editor counts.
#[cfg(feature = "lint")]
pub(crate) fn utf16_offset(source: &str, offset: u32) -> u32 {
    let end = usize::try_from(offset)
        .unwrap_or(usize::MAX)
        .min(source.len());
    let prefix = source.get(..end).unwrap_or(source);
    let units: usize = prefix.chars().map(char::len_utf16).sum();
    u32::try_from(units).unwrap_or(u32::MAX)
}
