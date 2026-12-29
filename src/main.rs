mod action;
mod browser;
mod cdp;
mod input;
mod launch;
mod mcp;
mod service;
mod setup;
mod view;

use action::Action;
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use clap::{Parser, Subcommand};
use std::{fs::OpenOptions, io::Write, os::unix::fs::OpenOptionsExt, path::PathBuf};

#[derive(Parser)]
#[command(
    version,
    about,
    after_help = "Use tabs, then snapshot TAB, then click TAB @ref or fill TAB @ref TEXT. Use --out FILE before screenshot to save a private PNG."
)]
struct Cli {
    #[arg(long, default_value_t = cdp::DEFAULT_PORT, help = "Loopback port of a running Brave instance")]
    port: u16,
    #[arg(long, value_name = "FILE")]
    out: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    #[command(about = "Install the binary, shared skill and user-level client configurations")]
    Install {
        #[arg(long)]
        dry_run: bool,
        #[arg(long, help = "Enable the persistent systemd user service")]
        service: bool,
        #[arg(
            long,
            help = "Prefer the system Node installation in the DeepSeek launcher PATH"
        )]
        dsh_system_node: bool,
    },
    #[command(about = "Verify installation and the running Brave connection")]
    Doctor,
    #[command(about = "Remove only settings and files created by this installation")]
    Uninstall {
        #[arg(long)]
        dry_run: bool,
    },
    #[command(about = "Serve Brave tools over MCP stdio")]
    Mcp,
    #[command(about = "Run the local user service on a private Unix socket")]
    Serve,
    #[command(flatten)]
    Browser(Action),
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    ensure!(
        cli.out.is_none() || matches!(cli.command, Command::Browser(Action::Screenshot(_))),
        "--out is only for screenshots"
    );
    match cli.command {
        Command::Install {
            dry_run,
            service,
            dsh_system_node,
        } => setup::run(
            if dsh_system_node {
                setup::Mode::InstallWithSystemNode
            } else {
                setup::Mode::Install
            },
            dry_run,
            service,
        ),
        Command::Uninstall { dry_run } => setup::run(setup::Mode::Uninstall, dry_run, false),
        Command::Doctor => {
            setup::run(setup::Mode::Doctor, true, false)?;
            println!(
                "{}",
                service::execute(cli.port, Action::Status(action::Empty {}))
                    .await?
                    .text
            );
            Ok(())
        }
        Command::Mcp => mcp::serve(cli.port).await,
        Command::Serve => service::serve(cli.port).await,
        Command::Browser(action) => {
            let reply = service::execute(cli.port, action).await?;
            if let Some(png) = reply.png {
                let bytes = STANDARD.decode(png)?;
                let file = cli
                    .out
                    .context("Pass --out PATH before screenshot to save the PNG")?;
                OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(&file)?
                    .write_all(&bytes)?;
                println!("Saved {}", file.display());
            }
            println!("{}", reply.text);
            Ok(())
        }
    }
}
