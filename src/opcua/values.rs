//! Maps decoded MBMap values to OPC UA data types and variants.

use crate::mbmap::{DataType, Register, Value};
use opcua::types::{DataTypeId, Variant};

/// OPC UA type used for a register. Scaled numbers are always Double.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Boolean,
    I16,
    U16,
    I32,
    U32,
    I64,
    U64,
    Double,
    Text,
}

impl Kind {
    pub fn data_type(self) -> DataTypeId {
        match self {
            Kind::Boolean => DataTypeId::Boolean,
            Kind::I16 => DataTypeId::Int16,
            Kind::U16 => DataTypeId::UInt16,
            Kind::I32 => DataTypeId::Int32,
            Kind::U32 => DataTypeId::UInt32,
            Kind::I64 => DataTypeId::Int64,
            Kind::U64 => DataTypeId::UInt64,
            Kind::Double => DataTypeId::Double,
            Kind::Text => DataTypeId::String,
        }
    }
}

pub fn kind_of(r: &Register) -> Kind {
    let scaled = r.scale != 1.0 || r.offset != 0.0;
    match r.data_type {
        DataType::Bool => Kind::Boolean,
        DataType::String => Kind::Text,
        DataType::F32 | DataType::F64 => Kind::Double,
        _ if scaled => Kind::Double,
        DataType::I16 => Kind::I16,
        DataType::U16 if r.bits.is_some() => Kind::U16,
        DataType::U16 => Kind::U16,
        DataType::I32 => Kind::I32,
        DataType::U32 => Kind::U32,
        DataType::I64 => Kind::I64,
        DataType::U64 => Kind::U64,
    }
}

pub fn to_variant(kind: Kind, v: &Value) -> Variant {
    match (kind, v) {
        (Kind::Boolean, Value::Bool(b)) => Variant::Boolean(*b),
        (Kind::Text, Value::Text(s)) => Variant::String(s.as_str().into()),
        (Kind::Double, Value::Float(f)) => Variant::Double(*f),
        (Kind::I16, Value::Int(n)) => Variant::Int16(*n as i16),
        (Kind::I32, Value::Int(n)) => Variant::Int32(*n as i32),
        (Kind::I64, Value::Int(n)) => Variant::Int64(*n),
        (Kind::U16, Value::UInt(n)) => Variant::UInt16(*n as u16),
        (Kind::U32, Value::UInt(n)) => Variant::UInt32(*n as u32),
        (Kind::U64, Value::UInt(n)) => Variant::UInt64(*n),
        _ => Variant::Empty, // type mismatch cannot happen for values decoded from this register
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mbmap::parse_str;

    fn reg(extra: &str, ty: &str) -> Register {
        let t = format!(r#"{{"mbmap":2,"vendor":"v","model":"m","registers":[{{"name":"x","area":"holding","address":0,"type":"{ty}"{extra}}}]}}"#);
        parse_str(&t).unwrap().0.registers[0].clone()
    }

    #[test]
    fn kinds_follow_type_and_scaling() {
        assert_eq!(kind_of(&reg("", "int16")), Kind::I16);
        assert_eq!(kind_of(&reg(r#","scale":0.1"#, "int16")), Kind::Double);
        assert_eq!(kind_of(&reg("", "float32")), Kind::Double);
        assert_eq!(kind_of(&reg("", "uint64")), Kind::U64);
        assert_eq!(kind_of(&reg(r#","length":2"#, "string")), Kind::Text);
    }

    #[test]
    fn variants_match_declared_type() {
        assert!(matches!(to_variant(Kind::I16, &Value::Int(-3)), Variant::Int16(-3)));
        assert!(matches!(to_variant(Kind::U32, &Value::UInt(9)), Variant::UInt32(9)));
        assert!(matches!(to_variant(Kind::Double, &Value::Float(1.5)), Variant::Double(_)));
        assert!(matches!(to_variant(Kind::Boolean, &Value::Int(1)), Variant::Empty));
    }
}
