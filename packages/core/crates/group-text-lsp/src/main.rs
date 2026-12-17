//! `wgn-lsp`: the group-text language server on stdin and stdout. Logs go to stderr.

use std::error::Error;

fn main() -> Result<(), Box<dyn Error + Sync + Send>> {
    let (connection, io_threads) = lsp_server::Connection::stdio();
    group_text_lsp::server::run(connection)?;
    io_threads.join()?;
    Ok(())
}
