//! `webgpu-nodes-mcp`: a stdio MCP server that opens, edits, saves and renders
//! webgpu-nodes projects with the core linked in natively. It also listens on
//! localhost for the open editor (the live bridge).

mod component;
mod groups;
mod live;
mod live_ops;
mod render;
mod server;
mod session;
mod view;

use std::sync::Arc;

use rmcp::ServiceExt;

struct Options {
    live_port: u16,
    origins: Vec<String>,
}

const USAGE: &str = "usage: webgpu-nodes-mcp [--live-port <port>] [--allow-origin <origin>]...
  --live-port     localhost port for the open editor (default 47821; 0 turns the bridge off).
                  It opens when live_status or live_attach_wait is first called.
  --allow-origin  an extra origin allowed to connect, e.g. https://example.com (repeatable)";

fn parse_args(args: impl Iterator<Item = String>) -> Result<Options, String> {
    let mut options = Options {
        live_port: live::DEFAULT_PORT,
        origins: live::DEFAULT_ORIGINS
            .iter()
            .map(|o| (*o).to_owned())
            .collect(),
    };
    let mut args = args;
    while let Some(arg) = args.next() {
        let (flag, inline) = match arg.split_once('=') {
            Some((flag, value)) => (flag.to_owned(), Some(value.to_owned())),
            None => (arg.clone(), None),
        };
        let mut value = || {
            inline
                .clone()
                .or_else(|| args.next())
                .ok_or_else(|| format!("{flag} needs a value"))
        };
        match flag.as_str() {
            "--live-port" => {
                let text = value()?;
                options.live_port = text
                    .parse()
                    .map_err(|_| format!("--live-port needs a port number, not \"{text}\""))?;
            }
            "--allow-origin" => options.origins.push(value()?),
            "--help" | "-h" => return Err(USAGE.to_owned()),
            other => return Err(format!("unknown argument \"{other}\"\n{USAGE}")),
        }
    }
    Ok(options)
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let options = match parse_args(std::env::args().skip(1)) {
        Ok(options) => options,
        Err(message) => {
            eprintln!("{message}");
            std::process::exit(2);
        }
    };
    let live = Arc::new(live::Live::new(options.live_port, options.origins));
    let service = server::Server::new(live)
        .serve(rmcp::transport::stdio())
        .await?;
    service.waiting().await?;
    Ok(())
}
