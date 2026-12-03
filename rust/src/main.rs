use electronjs_desktop_mcp_tool::server::{NAME, Server, VERSION};
use rmcp::ServiceExt;
use std::process::ExitCode;

const USAGE: &str = "Usage: electronjs-desktop-mcp-tool [--version|--help]";

fn main() -> ExitCode {
    // Tool futures nest deeply (run_script calls tools); the 2 MiB default
    // stack overflows in debug builds.
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_stack_size(8 << 20)
        .build()
        .expect("tokio runtime")
        .block_on(run())
}

async fn run() -> ExitCode {
    match std::env::args().nth(1).as_deref() {
        Some("version" | "--version" | "-v") => {
            println!("{VERSION}");
            return ExitCode::SUCCESS;
        }
        Some("--help" | "-h") => {
            println!(
                "{NAME}: stdio MCP server for Electron. Start it from an MCP client.\n{USAGE}"
            );
            return ExitCode::SUCCESS;
        }
        Some(other) => {
            eprintln!("Unknown argument: {other}\n{USAGE}");
            return ExitCode::from(1);
        }
        None => {}
    }

    let _ = *electronjs_desktop_mcp_tool::runtime::tools::STARTED_AT;
    // stdout carries JSON-RPC; logs go to stderr only.
    let service = match Server.serve(rmcp::transport::stdio()).await {
        Ok(s) => s,
        Err(e) => {
            eprintln!("{NAME}: {e}");
            return ExitCode::from(1);
        }
    };
    eprintln!("[{NAME}] {NAME} {VERSION} running on stdio");
    if let Err(e) = service.waiting().await {
        eprintln!("{NAME}: {e}");
        return ExitCode::from(1);
    }
    ExitCode::SUCCESS
}
