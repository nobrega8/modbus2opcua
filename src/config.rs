//! Gateway configuration (TOML). Validated before anything is started.

use serde::Deserialize;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default)]
    pub server: ServerConfig,
    #[serde(default)]
    pub devices: Vec<DeviceConfig>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerConfig {
    #[serde(default = "default_endpoint")]
    pub endpoint: String,
    /// Safe default: writes are refused unless this is explicitly `false`.
    #[serde(default = "yes")]
    pub read_only: bool,
    /// Phase 1 only offers the unsecured (SecurityPolicy None) endpoint. It must be
    /// enabled explicitly; the server refuses to start otherwise. Development use only.
    #[serde(default)]
    pub allow_insecure_none: bool,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self { endpoint: default_endpoint(), read_only: true, allow_insecure_none: false }
    }
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Transport {
    Tcp,
    Rtu,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceConfig {
    pub name: String,
    pub map: PathBuf,
    pub transport: Transport,
    /// `host:port` (TCP). The port defaults to the map's `port`.
    pub address: Option<String>,
    pub unit_id: Option<u8>,
    #[serde(default = "default_poll")]
    pub poll_interval_ms: u64,
    #[serde(default = "default_timeout")]
    pub timeout_ms: u64,
    pub serial_port: Option<String>,
    pub baud_rate: Option<u32>,
    pub data_bits: Option<u8>,
    pub parity: Option<String>,
    pub stop_bits: Option<u8>,
}

fn default_endpoint() -> String {
    "opc.tcp://0.0.0.0:4840".into()
}
fn yes() -> bool {
    true
}
fn default_poll() -> u64 {
    1000
}
fn default_timeout() -> u64 {
    1000
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("cannot read {0}: {1}")]
    Io(PathBuf, std::io::Error),
    #[error("invalid TOML in {0}: {1}")]
    Toml(PathBuf, toml::de::Error),
    #[error("{0}")]
    Invalid(String),
}

impl Config {
    /// Read, parse and validate. Relative map paths are resolved against the config file.
    pub fn load(path: &Path) -> Result<Config, ConfigError> {
        let text = std::fs::read_to_string(path).map_err(|e| ConfigError::Io(path.into(), e))?;
        let mut cfg = Self::parse(&text).map_err(|e| match e {
            ConfigError::Toml(_, e) => ConfigError::Toml(path.into(), e),
            e => e,
        })?;
        let dir = path.parent().unwrap_or(Path::new("."));
        for d in &mut cfg.devices {
            if d.map.is_relative() {
                d.map = dir.join(&d.map);
            }
        }
        Ok(cfg)
    }

    pub fn parse(text: &str) -> Result<Config, ConfigError> {
        let cfg: Config = toml::from_str(text).map_err(|e| ConfigError::Toml(PathBuf::new(), e))?;
        cfg.validate()?;
        Ok(cfg)
    }

    fn validate(&self) -> Result<(), ConfigError> {
        let bad = |m: String| Err(ConfigError::Invalid(m));
        if !self.server.endpoint.starts_with("opc.tcp://") {
            return bad(format!("server.endpoint {:?} must start with opc.tcp://", self.server.endpoint));
        }
        if self.devices.is_empty() {
            return bad("no [[devices]] configured".into());
        }
        let mut names = HashSet::new();
        for (i, d) in self.devices.iter().enumerate() {
            let at = format!("devices[{i}] ({:?})", d.name);
            let ok = !d.name.is_empty()
                && d.name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
            if !ok {
                return bad(format!("{at}: name must be non-empty and use only letters, digits, '_' or '-'"));
            }
            if !names.insert(d.name.as_str()) {
                return bad(format!("{at}: duplicate device name"));
            }
            if !(50..=3_600_000).contains(&d.poll_interval_ms) {
                return bad(format!("{at}: poll_interval_ms must be 50..=3600000"));
            }
            if !(10..=60_000).contains(&d.timeout_ms) {
                return bad(format!("{at}: timeout_ms must be 10..=60000"));
            }
            match d.transport {
                Transport::Tcp => match &d.address {
                    None => return bad(format!("{at}: transport \"tcp\" needs \"address\"")),
                    Some(a) if a.is_empty() => return bad(format!("{at}: address is empty")),
                    Some(_) => {}
                },
                Transport::Rtu => {
                    return bad(format!("{at}: transport \"rtu\" is not supported yet (Phase 3)"));
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OK: &str = r#"
[server]
endpoint = "opc.tcp://0.0.0.0:4840"

[[devices]]
name = "PM2100_01"
map = "./maps/pm.mbmap.json"
transport = "tcp"
address = "192.168.1.100:502"
unit_id = 1
"#;

    fn err(t: &str) -> String {
        Config::parse(t).unwrap_err().to_string()
    }

    #[test]
    fn valid_config_has_safe_defaults() {
        let c = Config::parse(OK).unwrap();
        assert!(c.server.read_only);
        assert_eq!(c.devices[0].poll_interval_ms, 1000);
    }

    #[test]
    fn rejects_problems() {
        assert!(err(&OK.replace("tcp\"", "tcp\"\nbogus = 1")).contains("bogus"));
        assert!(err("[server]").contains("no [[devices]]"));
        let dup = format!("{OK}\n[[devices]]{}", OK.split_once("[[devices]]").unwrap().1);
        assert!(err(&dup).contains("duplicate"));
        assert!(err(&OK.replace("PM2100_01", "bad name")).contains("name must"));
        assert!(err(&OK.replace("address = \"192.168.1.100:502\"", "")).contains("needs \"address\""));
        assert!(err(&OK.replace("unit_id = 1", "poll_interval_ms = 5")).contains("poll_interval_ms"));
        assert!(err(&OK.replace("opc.tcp://", "http://")).contains("opc.tcp://"));
        assert!(err(&OK.replace("\"tcp\"", "\"rtu\"")).contains("not supported yet"));
    }
}
