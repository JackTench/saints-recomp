//! Modules and their XEX headers.

use super::abi::imports;
use crate::memory::GuestMemory;

/// Looks up optional header `key` in the XEX header at `header` in guest
/// memory, and returns what `RtlImageXexHeaderField` does: the value itself
/// for keys with size class 0, the address of the value in the header entry
/// for size class 1, else the address of the data, which the entry holds as
/// an offset into the header. None if the header has no such key.
pub fn xex_header_field(mem: &GuestMemory, header: u32, key: u32) -> Option<u32> {
    let count = mem.load_u32(header + 0x14);
    (0..count).find_map(|i| {
        let entry = header + 0x18 + i * 8;
        (mem.load_u32(entry) == key).then(|| {
            let value = mem.load_u32(entry + 4);
            match key & 0xFF {
                0x00 => value,
                0x01 => entry + 4,
                _ => header + value,
            }
        })
    })
}

/// Optional header holding the title's system flags, privileges 0-31.
const SYSTEM_FLAGS: u32 = 0x0003_0000;

imports! {
    /// Whether the game's XEX grants privilege `privilege`: a bit number in
    /// its system flags.
    fn XexCheckExecutablePrivilege(cx, privilege: u32) -> bool {
        if privilege >= 32 {
            // Those are in another header, which this game has no use for.
            return false;
        }
        let flags = xex_header_field(cx.mem, super::get().module().header, SYSTEM_FLAGS).unwrap_or(0);
        flags & (1 << privilege) != 0
    }

    /// Returns an optional header's value or address (see
    /// [`xex_header_field`]), or 0 if the header has none.
    fn RtlImageXexHeaderField(cx, header: u32, key: u32) -> u32 {
        xex_header_field(cx.mem, header, key).unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::xex::{Xex, key};
    use std::path::Path;

    #[test]
    fn finds_fields_in_the_game_header() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../extracted/default.xex");
        let xex = Xex::read(&path).expect("extracted/default.xex: run the build script first");
        let mem = GuestMemory::reserve().unwrap();
        let header = 0x1000_0000;
        mem.commit(header, xex.header.len() as u32).unwrap();
        mem.write_bytes(header, &xex.header);

        // Size class 0: the value.
        assert_eq!(
            xex_header_field(&mem, header, key::ENTRY_POINT),
            Some(0x8271_78B0)
        );
        // Size class 1: where the value is.
        let image_base = xex_header_field(&mem, header, key::IMAGE_BASE_ADDRESS).unwrap();
        assert_eq!(mem.load_u32(image_base), 0x8200_0000);
        // Larger: where the data is.
        let tls = xex_header_field(&mem, header, key::TLS_INFO).unwrap();
        assert_eq!(mem.load_u32(tls), 64);
        assert_eq!(xex_header_field(&mem, header, 0x1234_5600), None);
    }
}
