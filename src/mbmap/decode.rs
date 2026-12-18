//! Raw Modbus words to typed engineering values, following SPEC section 6.

use super::model::*;

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Bool(bool),
    Int(i64),
    UInt(u64),
    Float(f64),
    Text(String),
}

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum DecodeError {
    #[error("register {name:?} needs {need} words, got {got}")]
    Length { name: String, need: usize, got: usize },
    #[error("register {name:?} uses a feature not supported yet: {what}")]
    Unsupported { name: String, what: &'static str },
}

/// Decode `words` (coil/discrete: one word, non-zero = set) read at `reg.address`.
pub fn decode(reg: &Register, words: &[u16]) -> Result<Value, DecodeError> {
    if let Some(what) = reg.unsupported {
        return Err(DecodeError::Unsupported { name: reg.name.clone(), what });
    }
    let need = reg.words as usize;
    if words.len() < need {
        return Err(DecodeError::Length { name: reg.name.clone(), need, got: words.len() });
    }
    let words = &words[..need];

    if reg.area.is_bit() {
        return Ok(Value::Bool(words[0] != 0));
    }
    if reg.data_type == DataType::Bool {
        // byte/word order do not apply to bool (SPEC 6).
        return Ok(Value::Bool(words[0] >> reg.bit.unwrap_or(0) & 1 == 1));
    }
    if reg.data_type == DataType::String {
        let mut bytes = Vec::with_capacity(need * 2);
        for w in words {
            let [hi, lo] = w.to_be_bytes();
            match reg.byte_order {
                Order::Big => bytes.extend([hi, lo]),
                Order::Little => bytes.extend([lo, hi]),
            }
        }
        let text: String = bytes.iter().map(|&b| b as char).collect();
        return Ok(Value::Text(text.trim_end_matches(['\0', ' ']).to_string()));
    }

    // Normalise to a big-endian word sequence (most significant first).
    let mut w: Vec<u16> = words
        .iter()
        .map(|&x| if reg.byte_order == Order::Little { x.swap_bytes() } else { x })
        .collect();
    if reg.word_order == Order::Little {
        w.reverse();
    }
    let raw = w.iter().fold(0u64, |acc, &x| acc << 16 | u64::from(x));

    let plain = reg.scale == 1.0 && reg.offset == 0.0;
    let scaled = |n: f64| Value::Float(n * reg.scale + reg.offset);

    Ok(match reg.data_type {
        DataType::F32 => scaled(f64::from(f32::from_bits(raw as u32))),
        DataType::F64 => scaled(f64::from_bits(raw)),
        DataType::U16 if reg.bits.is_some() => {
            let (bit, n) = (reg.bit.unwrap_or(0), reg.bits.unwrap_or(16));
            let field = (raw >> bit) & ((1u64 << n) - 1);
            if plain { Value::UInt(field) } else { scaled(field as f64) }
        }
        DataType::U16 | DataType::U32 | DataType::U64 => {
            if plain { Value::UInt(raw) } else { scaled(raw as f64) }
        }
        DataType::I16 => signed(raw as u16 as i16 as i64, plain, &scaled),
        DataType::I32 => signed(raw as u32 as i32 as i64, plain, &scaled),
        DataType::I64 => signed(raw as i64, plain, &scaled),
        DataType::Bool | DataType::String => unreachable!(),
    })
}

fn signed(n: i64, plain: bool, scaled: &dyn Fn(f64) -> Value) -> Value {
    if plain { Value::Int(n) } else { scaled(n as f64) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mbmap::parse_str;

    fn reg(json: &str) -> Register {
        let text = format!(
            r#"{{"mbmap":2,"vendor":"v","model":"m","registers":[{json}]}}"#
        );
        let (m, _) = parse_str(&text).expect("valid map");
        m.registers[0].clone()
    }

    fn r32(bo: &str, wo: &str) -> Register {
        reg(&format!(
            r#"{{"name":"x","area":"holding","address":0,"type":"uint32","byte_order":"{bo}","word_order":"{wo}"}}"#
        ))
    }

    // SPEC 6: wire order of 0x0A0B0C0D.
    #[test]
    fn byte_and_word_order_table() {
        let v = Value::UInt(0x0A0B0C0D);
        assert_eq!(decode(&r32("big", "big"), &[0x0A0B, 0x0C0D]), Ok(v.clone()));
        assert_eq!(decode(&r32("big", "little"), &[0x0C0D, 0x0A0B]), Ok(v.clone()));
        assert_eq!(decode(&r32("little", "big"), &[0x0B0A, 0x0D0C]), Ok(v.clone()));
        assert_eq!(decode(&r32("little", "little"), &[0x0D0C, 0x0B0A]), Ok(v));
    }

    #[test]
    fn uint64_little_word_reverses_all_four_registers() {
        let r = reg(r#"{"name":"x","area":"input","address":0,"type":"uint64","word_order":"little"}"#);
        let got = decode(&r, &[0x0007, 0x0006, 0x0005, 0x0004]);
        assert_eq!(got, Ok(Value::UInt(0x0004_0005_0006_0007)));
    }

    #[test]
    fn signed_types() {
        let r = reg(r#"{"name":"x","area":"holding","address":0,"type":"int16"}"#);
        assert_eq!(decode(&r, &[0xFFFE]), Ok(Value::Int(-2)));
        let r = reg(r#"{"name":"x","area":"holding","address":0,"type":"int32"}"#);
        assert_eq!(decode(&r, &[0xFFFF, 0xFFFF]), Ok(Value::Int(-1)));
    }

    #[test]
    fn float32_ieee() {
        let r = reg(r#"{"name":"x","area":"input","address":0,"type":"float32"}"#);
        let bits = 230.5f32.to_bits();
        assert_eq!(decode(&r, &[(bits >> 16) as u16, bits as u16]), Ok(Value::Float(230.5)));
    }

    #[test]
    fn scale_and_offset() {
        let r = reg(r#"{"name":"x","area":"holding","address":0,"type":"uint16","scale":0.1,"offset":-5}"#);
        assert_eq!(decode(&r, &[250]), Ok(Value::Float(250.0 * 0.1 - 5.0)));
    }

    #[test]
    fn bool_bit_and_bit_field() {
        let r = reg(r#"{"name":"x","area":"holding","address":0,"type":"bool","bit":3}"#);
        assert_eq!(decode(&r, &[0b1000]), Ok(Value::Bool(true)));
        assert_eq!(decode(&r, &[0b0111]), Ok(Value::Bool(false)));
        let r = reg(r#"{"name":"x","area":"holding","address":0,"type":"uint16","bit":12,"bits":4}"#);
        assert_eq!(decode(&r, &[0xA123]), Ok(Value::UInt(0xA)));
    }

    #[test]
    fn coil_bit() {
        let r = reg(r#"{"name":"x","area":"coil","address":0,"type":"bool"}"#);
        assert_eq!(decode(&r, &[1]), Ok(Value::Bool(true)));
    }

    #[test]
    fn string_trims_nul_and_space() {
        let r = reg(r#"{"name":"x","area":"holding","address":0,"type":"string","length":3}"#);
        assert_eq!(decode(&r, &[0x4142, 0x4300, 0x2000]), Ok(Value::Text("ABC".into())));
        let r = reg(r#"{"name":"x","area":"holding","address":0,"type":"string","length":1,"byte_order":"little"}"#);
        assert_eq!(decode(&r, &[0x4241]), Ok(Value::Text("AB".into())));
    }

    #[test]
    fn short_read_is_an_error() {
        let r = r32("big", "big");
        assert!(matches!(decode(&r, &[1]), Err(DecodeError::Length { .. })));
    }
}
