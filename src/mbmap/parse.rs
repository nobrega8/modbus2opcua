use super::model::*;
use serde_json::{Map, Value as J};
use std::collections::BTreeMap;
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
}

/// A validation problem, using the code names and JSON pointers of SPEC section 7.
#[derive(Debug, Clone)]
pub struct Issue {
    pub severity: Severity,
    pub code: &'static str,
    pub pointer: String,
    pub message: String,
}

impl Issue {
    pub fn error(code: &'static str, pointer: impl Into<String>, message: impl Into<String>) -> Self {
        Self { severity: Severity::Error, code, pointer: pointer.into(), message: message.into() }
    }
    pub fn warning(code: &'static str, pointer: impl Into<String>, message: impl Into<String>) -> Self {
        Self { severity: Severity::Warning, code, pointer: pointer.into(), message: message.into() }
    }
}

impl fmt::Display for Issue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let sev = if self.severity == Severity::Error { "error" } else { "warning" };
        write!(f, "{sev}[{}] {}: {}", self.code, if self.pointer.is_empty() { "/" } else { &self.pointer }, self.message)
    }
}

/// Parse an integer written as a JSON integer or a decimal / `0x` string (SPEC 2.1).
fn int(v: &J) -> Option<i64> {
    match v {
        J::Number(n) => n.as_i64(),
        J::String(s) => {
            let s = s.trim();
            let (neg, s) = s.strip_prefix('-').map_or((false, s), |r| (true, r));
            let n = if let Some(h) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
                i64::from_str_radix(h, 16).ok()?
            } else {
                s.parse::<i64>().ok()?
            };
            Some(if neg { -n } else { n })
        }
        _ => None,
    }
}

struct Ctx {
    issues: Vec<Issue>,
}

impl Ctx {
    fn err(&mut self, code: &'static str, ptr: &str, msg: impl Into<String>) {
        self.issues.push(Issue::error(code, ptr, msg));
    }
    fn warn(&mut self, code: &'static str, ptr: &str, msg: impl Into<String>) {
        self.issues.push(Issue::warning(code, ptr, msg));
    }

    fn string(&mut self, o: &Map<String, J>, key: &str, ptr: &str) -> Option<String> {
        match o.get(key)? {
            J::String(s) => Some(s.clone()),
            _ => {
                self.err("bad-json-type", &format!("{ptr}/{key}"), "expected a string");
                None
            }
        }
    }

    fn num(&mut self, o: &Map<String, J>, key: &str, ptr: &str) -> Option<f64> {
        match o.get(key)? {
            J::Number(n) => n.as_f64(),
            _ => {
                self.err("bad-json-type", &format!("{ptr}/{key}"), "expected a number");
                None
            }
        }
    }

    fn int_in(&mut self, o: &Map<String, J>, key: &str, ptr: &str, lo: i64, hi: i64) -> Option<i64> {
        let v = o.get(key)?;
        match int(v) {
            Some(n) if (lo..=hi).contains(&n) => Some(n),
            Some(_) => {
                self.err("bad-meta-value", &format!("{ptr}/{key}"), format!("must be in {lo}..={hi}"));
                None
            }
            None => {
                self.err("bad-json-type", &format!("{ptr}/{key}"), "expected an integer");
                None
            }
        }
    }

    fn order(&mut self, o: &Map<String, J>, ptr: &str, key: &str, code: &'static str) -> Option<Order> {
        match o.get(key)?.as_str() {
            Some("big") => Some(Order::Big),
            Some("little") => Some(Order::Little),
            _ => {
                self.err(code, &format!("{ptr}/{key}"), "must be \"big\" or \"little\"");
                None
            }
        }
    }
}

type Tables = BTreeMap<String, BTreeMap<i64, String>>;

fn table(ctx: &mut Ctx, v: &J, ptr: &str) -> Option<BTreeMap<i64, String>> {
    let Some(o) = v.as_object().filter(|o| !o.is_empty()) else {
        ctx.err("bad-enum", ptr, "a table needs at least one entry");
        return None;
    };
    let mut t = BTreeMap::new();
    for (k, label) in o {
        let key = int(&J::String(k.clone()));
        match (key, label.as_str()) {
            (Some(n), Some(l)) if !l.is_empty() => {
                if t.insert(n, l.to_string()).is_some() {
                    ctx.err("bad-enum", ptr, format!("key {k:?} repeats a value"));
                }
            }
            _ => {
                ctx.err("bad-enum", &format!("{ptr}/{k}"), "key must be an integer and label a non-empty string");
                return None;
            }
        }
    }
    Some(t)
}

/// Parse and validate map text. `Ok` carries warnings; `Err` carries all issues.
pub fn parse_str(text: &str) -> Result<(MbMap, Vec<Issue>), Vec<Issue>> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let root: J = serde_json::from_str(text)
        .map_err(|e| vec![Issue::error("not-json", "", e.to_string())])?;
    let Some(root) = root.as_object() else {
        return Err(vec![Issue::error("not-json", "", "top level must be an object")]);
    };

    let mut c = Ctx { issues: vec![] };

    for key in ["mbmap", "vendor", "model", "registers"] {
        if !root.contains_key(key) {
            c.err("missing-key", "", format!("missing required key \"{key}\""));
        }
    }
    if let Some(v) = root.get("mbmap") {
        if int(v) != Some(2) {
            c.err("bad-meta-value", "/mbmap", "only format version 2 is supported");
        }
    }
    let vendor = c.string(root, "vendor", "").unwrap_or_default();
    let model = c.string(root, "model", "").unwrap_or_default();
    let description = c.string(root, "description", "");
    let unit_id = c.int_in(root, "unit_id", "", 0, 255).unwrap_or(1) as u8;
    let port = c.int_in(root, "port", "", 1, 65535).unwrap_or(502) as u16;
    let max_regs = c.int_in(root, "max_read_registers", "", 1, 125).unwrap_or(125) as u16;
    let max_bits = c.int_in(root, "max_read_bits", "", 1, 2000).unwrap_or(2000) as u16;
    let base = c.int_in(root, "address_base", "", 0, 1).unwrap_or(0);
    if let Some(v) = root.get("address_base") {
        if !matches!(int(v), Some(0 | 1)) {
            c.err("bad-meta-value", "/address_base", "must be 0 or 1");
        }
    }
    let file_byte = c.order(root, "", "byte_order", "bad-meta-value").unwrap_or(Order::Big);
    let file_word = c.order(root, "", "word_order", "bad-meta-value").unwrap_or(Order::Big);

    let mut enums: Tables = Tables::new();
    if let Some(J::Object(es)) = root.get("enums") {
        for (name, t) in es {
            let ok_name = !name.is_empty()
                && name.chars().all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '_');
            if !ok_name {
                c.err("bad-enum", &format!("/enums/{name}"), "name may only use a-z, 0-9 and _");
            }
            if let Some(t) = table(&mut c, t, &format!("/enums/{name}")) {
                enums.insert(name.clone(), t);
            }
        }
    }
    for unsupported in ["identify", "function_reads"] {
        if root.contains_key(unsupported) {
            c.warn("unsupported", &format!("/{unsupported}"), "not supported by this gateway yet; ignored");
        }
    }

    let mut registers = Vec::new();
    match root.get("registers") {
        Some(J::Array(rows)) => {
            if rows.is_empty() {
                c.warn("no-rows", "/registers", "map has no registers");
            }
            for (i, row) in rows.iter().enumerate() {
                if let Some(r) = register(&mut c, row, i, base, file_byte, file_word, &enums) {
                    registers.push(r);
                }
            }
        }
        Some(_) => c.err("bad-json-type", "/registers", "expected an array"),
        None => {}
    }

    let mut seen = std::collections::HashSet::new();
    for (i, r) in registers.iter().enumerate() {
        if !seen.insert(&r.name) {
            c.warn("duplicate-name", &format!("/registers/{i}/name"), format!("name {:?} is used more than once", r.name));
        }
    }

    if c.issues.iter().any(|i| i.severity == Severity::Error) {
        return Err(c.issues);
    }
    Ok((
        MbMap { vendor, model, description, unit_id, port, max_read_registers: max_regs, max_read_bits: max_bits, registers },
        c.issues,
    ))
}

fn register(
    c: &mut Ctx,
    row: &J,
    i: usize,
    base: i64,
    file_byte: Order,
    file_word: Order,
    enums: &Tables,
) -> Option<Register> {
    let ptr = format!("/registers/{i}");
    let Some(o) = row.as_object() else {
        c.err("bad-json-type", &ptr, "a register must be an object");
        return None;
    };
    let before = c.issues.len();
    for key in ["name", "area", "address", "type"] {
        if !o.contains_key(key) {
            c.err("missing-key", &ptr, format!("register lacks \"{key}\""));
        }
    }
    let name = c.string(o, "name", &ptr).unwrap_or_default();
    if o.contains_key("name") && name.is_empty() {
        c.err("missing-key", &format!("{ptr}/name"), "name is empty");
    }
    let area = match o.get("area").and_then(J::as_str) {
        Some("coil") => Some(Area::Coil),
        Some("discrete") => Some(Area::Discrete),
        Some("input") => Some(Area::Input),
        Some("holding") => Some(Area::Holding),
        Some(_) => {
            c.err("bad-area", &format!("{ptr}/area"), "unknown area (lowercase coil, discrete, input, holding)");
            None
        }
        None => None,
    };
    let data_type = match o.get("type").and_then(J::as_str) {
        Some("bool") => Some(DataType::Bool),
        Some("int16") => Some(DataType::I16),
        Some("uint16") => Some(DataType::U16),
        Some("int32") => Some(DataType::I32),
        Some("uint32") => Some(DataType::U32),
        Some("float32") => Some(DataType::F32),
        Some("int64") => Some(DataType::I64),
        Some("uint64") => Some(DataType::U64),
        Some("float64") => Some(DataType::F64),
        Some("string") => Some(DataType::String),
        Some(_) => {
            c.err("bad-type", &format!("{ptr}/type"), "unknown type");
            None
        }
        None => None,
    };
    let address = match o.get("address").map(int) {
        Some(Some(a)) => Some(a),
        Some(None) => {
            c.err("bad-address", &format!("{ptr}/address"), "address must be an integer");
            None
        }
        None => None,
    };
    let (area, data_type, address) = (area?, data_type?, address?);

    if area.is_bit() && data_type != DataType::Bool {
        c.err("type-area", &format!("{ptr}/type"), "coil and discrete areas only hold bool");
    }
    let length = match o.get("length") {
        None => None,
        Some(v) => match int(v) {
            Some(n) if (1..=65535).contains(&n) => Some(n as u16),
            _ => {
                c.err("bad-length", &format!("{ptr}/length"), "length must be an integer >= 1");
                None
            }
        },
    };
    if data_type == DataType::String && length.is_none() && !o.contains_key("length") {
        c.err("missing-length", &ptr, "string registers need \"length\"");
    }
    let bit = c.int_in(o, "bit", &ptr, 0, 15).map(|b| b as u8);
    if o.get("bit").is_some_and(|v| int(v).is_some_and(|n| !(0..=15).contains(&n))) {
        c.issues.pop();
        c.err("bad-bit", &format!("{ptr}/bit"), "bit must be 0-15");
    }
    if data_type == DataType::Bool && !area.is_bit() && bit.is_none() && !o.contains_key("bit") {
        c.err("missing-bit", &ptr, "bool in input/holding needs \"bit\"");
    }
    let bits = c.int_in(o, "bits", &ptr, 1, 16).map(|b| b as u8);
    if let Some(n) = bits {
        let bad = data_type != DataType::U16 || area.is_bit() || bit.is_none_or(|b| b + n > 16);
        if bad {
            c.err("bad-bits", &format!("{ptr}/bits"), "bits needs uint16 in input/holding, with bit, and bit+bits <= 16");
        }
    }

    let words = match data_type {
        DataType::String => length.unwrap_or(1),
        t => t.words(),
    };
    let wire = address - base;
    if wire < 0 || wire + i64::from(if area.is_bit() { 1 } else { words }) - 1 > 65535 {
        c.err("address-range", &format!("{ptr}/address"), "address outside the valid range");
    }

    let access = match o.get("access").map(|v| v.as_str()) {
        None => Access::R,
        Some(Some("R")) => Access::R,
        Some(Some("W")) => Access::W,
        Some(Some("RW")) => Access::RW,
        _ => {
            c.err("bad-access", &format!("{ptr}/access"), "access must be \"R\", \"W\" or \"RW\"");
            Access::R
        }
    };
    if matches!(area, Area::Discrete | Area::Input) && access != Access::R {
        c.err("bad-access", &format!("{ptr}/access"), "discrete and input areas are read-only");
    }

    let byte_order = c.order(o, &ptr, "byte_order", "bad-byte-order").unwrap_or(file_byte);
    let word_order = c.order(o, &ptr, "word_order", "bad-byte-order").unwrap_or(file_word);
    let write_min = c.num(o, "write_min", &ptr);
    let write_max = c.num(o, "write_max", &ptr);
    if let (Some(a), Some(b)) = (write_min, write_max) {
        if a > b {
            c.err("bad-write-limit", &ptr, "write_min is greater than write_max");
        }
    }
    let labels = match o.get("enum") {
        None => None,
        Some(J::String(n)) => match enums.get(n) {
            Some(t) => Some(t.clone()),
            None => {
                c.err("unknown-enum", &format!("{ptr}/enum"), format!("enum {n:?} is not defined in \"enums\""));
                None
            }
        },
        Some(v) => table(c, v, &format!("{ptr}/enum")),
    };

    let mut unsupported = None;
    for (key, what) in [("scale_factor", "scale_factor"), ("parts", "parts"), ("firmware_min", "firmware ranges"), ("firmware_max", "firmware ranges")] {
        if o.contains_key(key) {
            unsupported = Some(what);
        }
    }
    if let Some(what) = unsupported {
        c.warn("unsupported", &ptr, format!("register {name:?}: {what} not supported yet; register skipped"));
    }

    if c.issues[before..].iter().any(|x| x.severity == Severity::Error) {
        return None;
    }
    Some(Register {
        name,
        group: c.string(o, "group", &ptr),
        area,
        address: wire as u16,
        data_type,
        words: if area.is_bit() { 1 } else { words },
        bit,
        bits,
        scale: c.num(o, "scale", &ptr).unwrap_or(1.0),
        offset: c.num(o, "offset", &ptr).unwrap_or(0.0),
        unit: c.string(o, "unit", &ptr),
        access,
        byte_order,
        word_order,
        write_min,
        write_max,
        labels,
        description: c.string(o, "description", &ptr),
        unsupported,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(regs: &str) -> String {
        format!(r#"{{"mbmap":2,"vendor":"v","model":"m","registers":[{regs}]}}"#)
    }
    fn codes(r: Result<(MbMap, Vec<Issue>), Vec<Issue>>) -> Vec<&'static str> {
        match r {
            Ok((_, w)) => w.iter().map(|i| i.code).collect(),
            Err(e) => e.iter().map(|i| i.code).collect(),
        }
    }

    #[test]
    fn minimal_map_and_defaults() {
        let (m, w) = parse_str(&map(r#"{"name":"V","area":"input","address":"0x10","type":"float32"}"#)).unwrap();
        assert!(w.is_empty());
        assert_eq!((m.unit_id, m.port, m.max_read_registers), (1, 502, 125));
        assert_eq!(m.registers[0].address, 16);
        assert_eq!(m.registers[0].words, 2);
    }

    #[test]
    fn address_base_one_shifts_wire_address() {
        let t = r#"{"mbmap":2,"vendor":"v","model":"m","address_base":1,"registers":[{"name":"a","area":"holding","address":1,"type":"uint16"}]}"#;
        assert_eq!(parse_str(t).unwrap().0.registers[0].address, 0);
        let t = t.replace(r#""address":1"#, r#""address":0"#);
        assert_eq!(codes(parse_str(&t)), ["address-range"]);
    }

    #[test]
    fn rejects_bad_maps_with_codes_and_pointers() {
        assert_eq!(codes(parse_str("{")), ["not-json"]);
        assert_eq!(codes(parse_str(r#"{"mbmap":2}"#)), ["missing-key", "missing-key", "missing-key"]);
        assert_eq!(codes(parse_str(&map(r#"{"name":"a","area":"Holding","address":0,"type":"uint16"}"#))), ["bad-area"]);
        assert_eq!(codes(parse_str(&map(r#"{"name":"a","area":"holding","address":0,"type":"u16"}"#))), ["bad-type"]);
        assert_eq!(codes(parse_str(&map(r#"{"name":"a","area":"holding","address":0,"type":"bool"}"#))), ["missing-bit"]);
        assert_eq!(codes(parse_str(&map(r#"{"name":"a","area":"holding","address":0,"type":"string"}"#))), ["missing-length"]);
        assert_eq!(codes(parse_str(&map(r#"{"name":"a","area":"coil","address":0,"type":"uint16"}"#))), ["type-area"]);
        assert_eq!(codes(parse_str(&map(r#"{"name":"a","area":"input","address":0,"type":"uint16","access":"RW"}"#))), ["bad-access"]);
        assert_eq!(codes(parse_str(&map(r#"{"name":"a","area":"holding","address":0,"type":"uint16","enum":"nope"}"#))), ["unknown-enum"]);
        assert_eq!(codes(parse_str(&map(r#"{"name":"a","area":"holding","address":0,"type":"uint16","bit":16}"#))), ["bad-bit"]);
        let e = parse_str(&map(r#"{"name":"a","area":"holding","address":0,"type":"uint16","write_min":5,"write_max":1}"#)).unwrap_err();
        assert_eq!(e[0].code, "bad-write-limit");
        assert_eq!(e[0].pointer, "/registers/0");
    }

    #[test]
    fn unsupported_features_warn_and_are_flagged() {
        let (m, w) = parse_str(&map(r#"{"name":"a","area":"holding","address":0,"type":"int16","scale_factor":"b"}"#)).unwrap();
        assert_eq!(w[0].code, "unsupported");
        assert_eq!(m.registers[0].unsupported, Some("scale_factor"));
    }

    #[test]
    fn enums_by_name_and_inline() {
        let t = r#"{"mbmap":2,"vendor":"v","model":"m","enums":{"s":{"0":"Off","0x1":"On"}},"registers":[
            {"name":"a","area":"holding","address":0,"type":"uint16","enum":"s"},
            {"name":"b","area":"holding","address":1,"type":"uint16","enum":{"2":"X"}}]}"#;
        let m = parse_str(t).unwrap().0;
        assert_eq!(m.registers[0].labels.as_ref().unwrap()[&1], "On");
        assert_eq!(m.registers[1].labels.as_ref().unwrap()[&2], "X");
    }

    #[test]
    fn duplicate_names_warn_and_bom_is_ignored() {
        let t = format!("\u{feff}{}", map(r#"{"name":"a","area":"holding","address":0,"type":"uint16"},{"name":"a","area":"holding","address":1,"type":"uint16"}"#));
        assert_eq!(codes(parse_str(&t)), ["duplicate-name"]);
    }
}
