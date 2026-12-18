use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Area {
    Coil,
    Discrete,
    Input,
    Holding,
}

impl Area {
    pub fn is_bit(self) -> bool {
        matches!(self, Area::Coil | Area::Discrete)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataType {
    Bool,
    I16,
    U16,
    I32,
    U32,
    F32,
    I64,
    U64,
    F64,
    String,
}

impl DataType {
    /// Registers occupied (strings use `Register::length`).
    pub fn words(self) -> u16 {
        match self {
            DataType::Bool | DataType::I16 | DataType::U16 => 1,
            DataType::I32 | DataType::U32 | DataType::F32 => 2,
            DataType::I64 | DataType::U64 | DataType::F64 => 4,
            DataType::String => 0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Order {
    Big,
    Little,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    R,
    W,
    RW,
}

impl Access {
    pub fn readable(self) -> bool {
        matches!(self, Access::R | Access::RW)
    }
    pub fn writable(self) -> bool {
        matches!(self, Access::W | Access::RW)
    }
}

#[derive(Debug, Clone)]
pub struct Register {
    pub name: String,
    pub group: Option<String>,
    pub area: Area,
    /// Address on the wire (already adjusted for `address_base`).
    pub address: u16,
    pub data_type: DataType,
    /// Registers (or bits for coil/discrete) read from the device.
    pub words: u16,
    pub bit: Option<u8>,
    pub bits: Option<u8>,
    pub scale: f64,
    pub offset: f64,
    pub unit: Option<String>,
    pub access: Access,
    pub byte_order: Order,
    pub word_order: Order,
    pub write_min: Option<f64>,
    pub write_max: Option<f64>,
    pub labels: Option<BTreeMap<i64, String>>,
    pub description: Option<String>,
    /// Feature of the spec this gateway does not support yet.
    pub unsupported: Option<&'static str>,
}

#[derive(Debug, Clone)]
pub struct MbMap {
    pub vendor: String,
    pub model: String,
    pub description: Option<String>,
    pub unit_id: u8,
    pub port: u16,
    pub max_read_registers: u16,
    pub max_read_bits: u16,
    pub registers: Vec<Register>,
}
