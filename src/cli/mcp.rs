use std::process::ExitCode;
use std::time::Duration;

use anyhow::Result;
use clap::Args;

use crate::config::WorkspacePaths;
use crate::mcp::{McpServer, McpServerConfig};

#[derive(Debug, Args)]
pub struct McpArgs {
    /// Timeout in seconds waiting for the persistent headless PoB2 worker hello frame
    #[arg(long, default_value_t = 30, value_parser = clap::value_parser!(u64).range(1..))]
    pub boot_timeout_secs: u64,

    /// Default timeout in seconds per PoB2 worker RPC request (can be overridden per tool call)
    #[arg(long, default_value_t = 60, value_parser = clap::value_parser!(u64).range(1..))]
    pub request_timeout_secs: u64,

    /// Pre-boot the persistent PoB2 worker before entering the stdio MCP loop (default: lazy boot on first PoB2 tool call)
    #[arg(long)]
    pub eager_worker: bool,
}

pub fn run(paths: &WorkspacePaths, args: McpArgs) -> Result<ExitCode> {
    let config = McpServerConfig {
        boot_timeout: Duration::from_secs(args.boot_timeout_secs),
        default_request_timeout: Duration::from_secs(args.request_timeout_secs),
        eager_worker: args.eager_worker,
    };
    let mut server = McpServer::new(paths.clone(), config)?;
    server.run_stdio()?;
    Ok(ExitCode::SUCCESS)
}
