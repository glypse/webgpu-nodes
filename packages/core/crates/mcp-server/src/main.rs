//! `webgpu-nodes-mcp`: a stdio MCP server that opens, edits, saves and renders
//! webgpu-nodes projects with the core linked in natively.

mod component;
mod groups;
mod render;
mod script;
mod server;
mod session;
mod view;

use rmcp::ServiceExt;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let service = server::Server::new()
        .serve(rmcp::transport::stdio())
        .await?;
    service.waiting().await?;
    Ok(())
}
