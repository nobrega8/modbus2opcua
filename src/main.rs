mod config;
mod mbmap;
mod opcua;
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
    /// Run the gateway (default)
    Run,
}

/// Exit codes: 0 ok, 1 runtime failure, 2 invalid configuration or map.
const EXIT_INVALID: u8 = 2;

fn main() -> ExitCode {
    let cli = Cli::parse();
    match cli.command {
        Some(Cmd::Check) => check(&cli.config),
        Some(Cmd::Run) | None => run(&cli.config),
    }
}

fn run(path: &Path) -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();
    let rt = match tokio::runtime::Runtime::new() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("cannot start runtime: {e}");
            return ExitCode::FAILURE;
        }
    };
    match rt.block_on(gateway(path)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(GatewayError::Invalid(m)) => {
            tracing::error!("{m}");
            ExitCode::from(EXIT_INVALID)
        }
        Err(GatewayError::Runtime(m)) => {
            tracing::error!("{m}");
            ExitCode::FAILURE
        }
    }
}

enum GatewayError {
    Invalid(String),
    Runtime(String),
}

async fn gateway(path: &Path) -> Result<(), GatewayError> {
    use std::sync::Arc;
    use std::time::Duration;
    let invalid = |e: String| GatewayError::Invalid(e);

    let cfg = config::Config::load(path).map_err(|e| invalid(e.to_string()))?;
    if !cfg.server.allow_insecure_none {
        return Err(invalid(
            "only the unsecured OPC UA endpoint exists yet (OPC UA security is planned for Phase 4); \
             set server.allow_insecure_none = true to accept this for development"
                .into(),
        ));
    }
    tracing::warn!("OPC UA endpoint has NO security (SecurityPolicy None): development use only");
    if !cfg.server.read_only {
        tracing::warn!("server.read_only = false has no effect yet: writes are not implemented");
    }
    let settings = opcua::parse_endpoint(&cfg.server.endpoint).map_err(invalid)?;

    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    let mut specs = Vec::new();
    let mut tasks = Vec::new();
    for d in &cfg.devices {
        let (map, warnings) = mbmap::load(&d.map).map_err(|issues| {
            invalid(format!(
                "{}: {}",
                d.map.display(),
                issues.iter().map(|i| i.to_string()).collect::<Vec<_>>().join("; ")
            ))
        })?;
        for w in warnings {
            tracing::warn!(device = %d.name, "{w}");
        }
        if let Some(name) = poll::plan::unreadable(&map).first() {
            return Err(invalid(format!("{}: register {name:?} is larger than the device's read limit", d.name)));
        }
        let map = Arc::new(map);
        let handle = store::DeviceHandle::new(&d.name, map.registers.len());
        let target = poll::engine::TcpTarget {
            address: d.address.clone().unwrap_or_default(),
            unit_id: d.unit_id.unwrap_or(map.unit_id),
            timeout: Duration::from_millis(d.timeout_ms),
        };
        tasks.push(tokio::spawn(poll::engine::run_tcp(
            (*map).clone(),
            target,
            Duration::from_millis(d.poll_interval_ms),
            handle.clone(),
            stop_rx.clone(),
        )));
        specs.push(opcua::DeviceSpec { handle, map });
    }

    let (server, handle) = opcua::build(&settings, specs).map_err(GatewayError::Runtime)?;
    let h = handle.clone();
    tokio::spawn(async move {
        let _ = tokio::signal::ctrl_c().await;
        tracing::info!("shutting down");
        h.cancel();
    });
    tracing::info!(endpoint = %cfg.server.endpoint, "gateway started");
    let result = server.run().await;
    let _ = stop_tx.send(true);
    for t in tasks {
        let _ = t.await;
    }
    result.map_err(GatewayError::Runtime)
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
