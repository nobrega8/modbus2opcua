mod config;
mod mbmap;
mod poll;
mod store;

use clap::{Parser, Subcommand};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[derive(Parser)]
#[command(name = "modbus-opcua", version, about = "Modbus to OPC UA gateway driven by MBMap register maps")]
struct Cli {
    /// Path to the gateway TOML configuration
    #[arg(long, short, global = true, default_value = "gateway.toml")]
    config: PathBuf,
    #[command(subcommand)]
    command: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Validate the configuration and referenced maps without starting the server
    Check,
}

/// Exit codes: 0 ok, 1 runtime failure, 2 invalid configuration or map.
const EXIT_INVALID: u8 = 2;

fn main() -> ExitCode {
    let cli = Cli::parse();
    match cli.command {
        Some(Cmd::Check) | None => check(&cli.config),
    }
}

fn check(path: &Path) -> ExitCode {
    let cfg = match config::Config::load(path) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("config error: {e}");
            return ExitCode::from(EXIT_INVALID);
        }
    };
    let mut failed = false;
    for d in &cfg.devices {
        match mbmap::load(&d.map) {
            Err(issues) => {
                failed = true;
                for i in issues {
                    eprintln!("{} [{}]: {i}", d.name, d.map.display());
                }
            }
            Ok((map, warnings)) => {
                for w in warnings {
                    eprintln!("{} [{}]: {w}", d.name, d.map.display());
                }
                for name in poll::plan::unreadable(&map) {
                    failed = true;
                    eprintln!("{}: register {name:?} is larger than the device's read limit", d.name);
                }
                let blocks = poll::plan::plan_reads(&map);
                println!(
                    "{}: ok ({} {}, {} registers, {} read requests)",
                    d.name, map.vendor, map.model, map.registers.len(), blocks.len()
                );
            }
        }
    }
    if failed {
        ExitCode::from(EXIT_INVALID)
    } else {
        ExitCode::SUCCESS
    }
}
