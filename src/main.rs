//! comfy-draw: an MCP server over stdio that lets Claude draw pictures with a
//! local ComfyUI, and the commands that manage it (README.md).
//!
//! In the MCP server standard output carries the protocol; diagnostics, and
//! everything the commands say, go to standard error.

// Tests may panic (clippy.toml allows the rest of the panicking lints in tests).
#![cfg_attr(
    test,
    allow(
        clippy::disallowed_macros,
        clippy::panic,
        reason = "tests fail by panicking"
    )
)]

mod comfy;
mod launcher;
mod output;
mod project;
mod server;
mod workflow;

use std::process::ExitCode;

use clap::{Parser, Subcommand};
use mimalloc::MiMalloc;
use rmcp::ServiceExt as _;
use rmcp::transport::stdio;

use crate::comfy::Client;
use crate::launcher::Launcher;
use crate::server::ComfyDraw;

const DEFAULT_COMFY_URL: &str = "http://127.0.0.1:8188";

/// All Rust allocations go through mimalloc.
#[global_allocator]
static GLOBAL: MiMalloc = MiMalloc;

/// Lets Claude Code draw pictures with a local ComfyUI.
///
/// Without a command it serves MCP over stdio: that is what Claude Code runs.
/// ComfyUI starts by itself with the first picture.
#[derive(Debug, Parser)]
#[command(version)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Subcommand)]
enum Command {
    /// Let Claude Code draw in this repository (writes .mcp.json)
    Add,
    /// Take comfy-draw out of this repository's .mcp.json
    Remove,
    /// Say whether ComfyUI runs, and on what
    Status,
    /// Stop ComfyUI and free the GPU
    Stop,
}

#[tokio::main]
async fn main() -> ExitCode {
    // `--help`, `--version` and a wrong command end the process here.
    let cli = Cli::parse();
    match run(cli.command).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("comfy-draw: {message}");
            ExitCode::FAILURE
        }
    }
}

async fn run(command: Option<Command>) -> Result<(), String> {
    let Some(command) = command else {
        return serve().await;
    };
    match command {
        Command::Add => {
            let here = std::env::current_dir().map_err(|e| e.to_string())?;
            let message = project::add(&here).map_err(|e| e.to_string())?;
            eprintln!("{message}");
            Ok(())
        }
        Command::Remove => {
            let here = std::env::current_dir().map_err(|e| e.to_string())?;
            let message = project::remove(&here).map_err(|e| e.to_string())?;
            eprintln!("{message}");
            Ok(())
        }
        Command::Status => status().await,
        Command::Stop => stop(),
    }
}

fn comfy_url() -> String {
    std::env::var("COMFY_URL").unwrap_or_else(|_| DEFAULT_COMFY_URL.to_owned())
}

async fn serve() -> Result<(), String> {
    let url = comfy_url();
    let comfy = Client::new(&url).map_err(|e| e.to_string())?;
    // Docker is started only for our own ComfyUI, not for an address given
    // by hand.
    let launcher = if url.trim_end_matches('/') == DEFAULT_COMFY_URL {
        Some(Launcher::from_env().map_err(|e| e.to_string())?)
    } else {
        None
    };
    let server = ComfyDraw::new(comfy, output::default_dir(), launcher);
    let service = server
        .serve(stdio())
        .await
        .map_err(|e| format!("could not start the MCP session: {e}"))?;
    service
        .waiting()
        .await
        .map_err(|e| format!("the MCP session ended with an error: {e}"))?;
    Ok(())
}

async fn status() -> Result<(), String> {
    let launcher = Launcher::from_env().map_err(|e| e.to_string())?;
    if !launcher.is_running().map_err(|e| e.to_string())? {
        eprintln!("ComfyUI is not running. The first picture starts it.");
        return Ok(());
    }
    let comfy = Client::new(&comfy_url()).map_err(|e| e.to_string())?;
    // Without a launcher, a ComfyUI that does not answer is reported as such.
    let server = ComfyDraw::new(comfy, output::default_dir(), None);
    eprintln!("{}", server.status().await?);
    Ok(())
}

fn stop() -> Result<(), String> {
    let launcher = Launcher::from_env().map_err(|e| e.to_string())?;
    let was_running = launcher.is_running().map_err(|e| e.to_string())?;
    // Also removes a container that has already exited.
    launcher.stop().map_err(|e| e.to_string())?;
    eprintln!(
        "{}",
        if was_running {
            "ComfyUI is stopped."
        } else {
            "ComfyUI was not running."
        }
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use clap::error::ErrorKind;
    use clap::{CommandFactory as _, Parser as _};

    use super::{Cli, Command};

    fn parse(args: &[&str]) -> Result<Option<Command>, ErrorKind> {
        Cli::try_parse_from(["comfy-draw"].iter().chain(args))
            .map(|cli| cli.command)
            .map_err(|error| error.kind())
    }

    #[test]
    fn the_command_line_is_well_formed() {
        Cli::command().debug_assert();
    }

    #[test]
    fn no_command_serves_and_each_word_is_one() {
        assert_eq!(parse(&[]), Ok(None));
        assert_eq!(parse(&["add"]), Ok(Some(Command::Add)));
        assert_eq!(parse(&["remove"]), Ok(Some(Command::Remove)));
        assert_eq!(parse(&["status"]), Ok(Some(Command::Status)));
        assert_eq!(parse(&["stop"]), Ok(Some(Command::Stop)));
    }

    #[test]
    fn help_version_and_mistakes_are_told_apart() {
        assert_eq!(parse(&["--help"]), Err(ErrorKind::DisplayHelp));
        assert_eq!(parse(&["help", "stop"]), Err(ErrorKind::DisplayHelp));
        assert_eq!(parse(&["--version"]), Err(ErrorKind::DisplayVersion));
        assert_eq!(parse(&["start"]), Err(ErrorKind::InvalidSubcommand));
        assert_eq!(parse(&["stop", "now"]), Err(ErrorKind::UnknownArgument));
    }
}
