//! What one Thumb instruction does with memory.

/// Where an instruction reads or writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Access {
    /// Number of the register with the address.
    pub base: u8,
    pub offset: i32,
    /// Register that is added, and by how many bits it is shifted.
    pub index: Option<(u8, u8)>,
    pub bytes: u32,
    pub store: bool,
    /// Whether the address must be a multiple of 4 on every Cortex-M.
    pub aligned: bool,
}

/// `None` for instructions that do not use memory, or only what is next to the
/// code.
pub fn decode(first: u16, second: u16) -> Option<Access> {
    let bits = |value: u16, at: u32, count: u32| value >> at & ((1 << count) - 1);
    let low = |at| bits(first, at, 3) as u8;
    let plain = |base, offset: u16, bytes, store| Access {
        base,
        offset: offset.into(),
        index: None,
        bytes,
        store,
        aligned: false,
    };
    match first >> 12 {
        5 => {
            let (bytes, store) = [
                (4, true),
                (2, true),
                (1, true),
                (1, false),
                (4, false),
                (2, false),
                (1, false),
                (2, false),
            ][usize::from(bits(first, 9, 3))];
            return Some(Access {
                index: Some((low(6), 0)),
                ..plain(low(3), 0, bytes, store)
            });
        }
        kind @ 6..=8 => {
            let size = [4, 1, 2][usize::from(kind - 6)];
            let offset = bits(first, 6, 5) * size;
            let store = bits(first, 11, 1) == 0;
            return Some(plain(low(3), offset, size.into(), store));
        }
        9 => return Some(plain(13, bits(first, 0, 8) * 4, 4, bits(first, 11, 1) == 0)),
        12 => {
            let bytes = (first & 0xff).count_ones() * 4;
            return Some(Access {
                aligned: true,
                ..plain(low(8), 0, bytes, bits(first, 11, 1) == 0)
            });
        }
        _ => {}
    }
    match first {
        // PUSH and POP
        0xb400..=0xb5ff | 0xbc00..=0xbdff => {
            let store = first < 0xb600;
            let bytes = (first & 0x1ff).count_ones() * 4;
            let offset = if store { -(bytes as i32) } else { 0 };
            return Some(Access {
                offset,
                aligned: true,
                ..plain(13, 0, bytes, store)
            });
        }
        0xe800.. => {}
        _ => return None,
    }
    let base = (first & 15) as u8;
    if base == 15 {
        return None;
    }
    let store = bits(first, 4, 1) == 0;
    let up = |set: bool, offset: u16| match set {
        true => i32::from(offset),
        false => -i32::from(offset),
    };
    // One value
    if first & 0xfe00 == 0xf800 {
        let bytes = [1, 2, 4, 0][usize::from(bits(first, 5, 2))];
        // Without a target register it is only a hint to the cache.
        if bytes == 0 || !store && second >> 12 == 15 && bytes < 4 {
            return None;
        }
        let access = plain(base, 0, bytes, store);
        if first & 0x80 != 0 {
            let offset = i32::from(second & 0xfff);
            return Some(Access { offset, ..access });
        }
        if second & 0x800 != 0 {
            let before = second & 0x400 != 0;
            let offset = up(second & 0x200 != 0, if before { second & 0xff } else { 0 });
            return Some(Access { offset, ..access });
        }
        let index = Some(((second & 15) as u8, bits(second, 4, 2) as u8));
        return (second & 0x7c0 == 0).then_some(Access { index, ..access });
    }
    let access = Access {
        aligned: true,
        ..plain(base, 0, 4, store)
    };
    // LDRD, STRD, LDREX, STREX
    if first & 0xfe40 == 0xe840 {
        let (before, add, back) = (first & 0x100 != 0, first & 0x80 != 0, first & 0x20 != 0);
        if !before && !back {
            // TT of ARMv8-M only asks who may use an address.
            if store && second >> 12 == 15 {
                return None;
            }
            let offset = i32::from(second & 0xff) * 4;
            return (!add).then_some(Access { offset, ..access });
        }
        let offset = up(add, if before { (second & 0xff) * 4 } else { 0 });
        let bytes = 8;
        return Some(Access {
            offset,
            bytes,
            ..access
        });
    }
    // LDM, STM
    if matches!(first & 0xffc0, 0xe880 | 0xe900) {
        let bytes = second.count_ones() * 4;
        let down = first & 0xffc0 == 0xe900;
        return Some(Access {
            offset: if down { -(bytes as i32) } else { 0 },
            bytes,
            ..access
        });
    }
    // VLDR, VSTR
    if first & 0xff20 == 0xed00 && second & 0xe00 == 0xa00 {
        let offset = up(first & 0x80 != 0, (second & 0xff) * 4);
        let bytes = if second & 0x100 != 0 { 8 } else { 4 };
        return Some(Access {
            offset,
            bytes,
            ..access
        });
    }
    None
}

/// The register that a division divides by.
pub fn divisor(first: u16, second: u16) -> Option<u8> {
    let division = matches!(first & 0xfff0, 0xfb90 | 0xfbb0) && second & 0xf0f0 == 0xf0f0;
    division.then_some((second & 15) as u8)
}
