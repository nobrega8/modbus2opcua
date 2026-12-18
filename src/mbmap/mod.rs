//! MBMap v2 reader. Spec: https://github.com/nobrega8/mbmap-library (SPEC.md).
//! Pure data code: no IO besides `load`, no Modbus or OPC UA dependencies.

mod decode;
mod model;
mod parse;

pub use decode::{decode, DecodeError, Value};
pub use model::*;
pub use parse::{parse_str, Issue, Severity};

use std::path::Path;

/// Load and validate a map file. Errors carry the file path.
pub fn load(path: &Path) -> Result<(MbMap, Vec<Issue>), Vec<Issue>> {
    let bytes = std::fs::read(path).map_err(|e| {
        vec![Issue::error("io", "", format!("{}: {e}", path.display()))]
    })?;
    let text = std::str::from_utf8(&bytes)
        .map_err(|_| vec![Issue::error("not-utf8", "", "file is not valid UTF-8")])?;
    parse_str(text)
}
