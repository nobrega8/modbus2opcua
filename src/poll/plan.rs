//! Groups register reads into Modbus requests (pure; no IO).

use crate::mbmap::{Area, MbMap};

/// One Modbus request and the registers (by index into `MbMap::registers`) it serves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadBlock {
    pub area: Area,
    pub start: u16,
    pub count: u16,
    pub members: Vec<usize>,
}

/// Merge readable, supported registers into contiguous requests per area.
/// Only touching or overlapping ranges are merged (never reads gaps, which a
/// device might reject), and no request exceeds the map's block limits.
pub fn plan_reads(map: &MbMap) -> Vec<ReadBlock> {
    let mut blocks = Vec::new();
    for area in [Area::Coil, Area::Discrete, Area::Input, Area::Holding] {
        let limit = if area.is_bit() { map.max_read_bits } else { map.max_read_registers };
        let mut regs: Vec<(usize, u32, u32)> = map
            .registers
            .iter()
            .enumerate()
            .filter(|(_, r)| r.area == area && r.access.readable() && r.unsupported.is_none())
            .map(|(i, r)| (i, u32::from(r.address), u32::from(r.address) + u32::from(r.words)))
            .collect();
        regs.sort_by_key(|&(i, s, e)| (s, e, i));

        let mut cur: Option<(u32, u32, Vec<usize>)> = None;
        for (i, s, e) in regs {
            if e - s > u32::from(limit) {
                continue; // cannot fit in one request; reported by validate_plan
            }
            match &mut cur {
                Some((cs, ce, m)) if s <= *ce && e.max(*ce) - *cs <= u32::from(limit) => {
                    *ce = (*ce).max(e);
                    m.push(i);
                }
                _ => {
                    if let Some((cs, ce, m)) = cur.take() {
                        blocks.push(ReadBlock { area, start: cs as u16, count: (ce - cs) as u16, members: m });
                    }
                    cur = Some((s, e, vec![i]));
                }
            }
        }
        if let Some((cs, ce, m)) = cur {
            blocks.push(ReadBlock { area, start: cs as u16, count: (ce - cs) as u16, members: m });
        }
    }
    blocks
}

/// Registers that can never be read because they exceed the device's block limit.
pub fn unreadable(map: &MbMap) -> Vec<&str> {
    map.registers
        .iter()
        .filter(|r| {
            let limit = if r.area.is_bit() { map.max_read_bits } else { map.max_read_registers };
            r.access.readable() && r.unsupported.is_none() && r.words > limit
        })
        .map(|r| r.name.as_str())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mbmap::parse_str;

    fn plan(extra: &str, regs: &[(&str, u32, &str)]) -> Vec<(Area, u16, u16, usize)> {
        let rows: Vec<String> = regs
            .iter()
            .enumerate()
            .map(|(i, (area, addr, ty))| format!(r#"{{"name":"r{i}","area":"{area}","address":{addr},"type":"{ty}"}}"#))
            .collect();
        let t = format!(r#"{{"mbmap":2,"vendor":"v","model":"m"{extra},"registers":[{}]}}"#, rows.join(","));
        let m = parse_str(&t).unwrap().0;
        plan_reads(&m).into_iter().map(|b| (b.area, b.start, b.count, b.members.len())).collect()
    }

    #[test]
    fn merges_contiguous_and_splits_on_gaps() {
        let p = plan("", &[("holding", 0, "float32"), ("holding", 2, "uint16"), ("holding", 10, "uint16")]);
        assert_eq!(p, [(Area::Holding, 0, 3, 2), (Area::Holding, 10, 1, 1)]);
    }

    #[test]
    fn areas_are_never_mixed_and_order_is_independent_of_input() {
        let p = plan("", &[("holding", 1, "uint16"), ("input", 0, "uint16"), ("holding", 0, "uint16")]);
        assert_eq!(p, [(Area::Input, 0, 1, 1), (Area::Holding, 0, 2, 2)]);
    }

    #[test]
    fn respects_max_read_registers() {
        let p = plan(r#","max_read_registers":4"#, &[("holding", 0, "float64"), ("holding", 4, "float32"), ("holding", 6, "float32")]);
        assert_eq!(p, [(Area::Holding, 0, 4, 1), (Area::Holding, 4, 4, 2)]);
    }

    #[test]
    fn bits_use_max_read_bits() {
        let p = plan(r#","max_read_bits":2"#, &[("coil", 0, "bool"), ("coil", 1, "bool"), ("coil", 2, "bool")]);
        assert_eq!(p, [(Area::Coil, 0, 2, 2), (Area::Coil, 2, 1, 1)]);
    }
}
