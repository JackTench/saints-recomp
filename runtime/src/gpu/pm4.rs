//! PM4, the packet format of the GPU's command stream: a header word, then
//! the packet's words. Words are 32-bit; Direct3D writes them big-endian, as
//! guest data, and the command processor reads them so.

/// What a packet header says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Header {
    /// Writes `count` registers from `base` (each to `base` if
    /// `one_register`).
    Type0 {
        base: u32,
        count: u32,
        one_register: bool,
    },
    /// Writes two registers.
    Type1 { first: u32, second: u32 },
    /// One word, skipped.
    Type2,
    /// A command, with `count` words. Predicated, it runs only if the bin
    /// mask and select share a bit.
    Type3 {
        opcode: u8,
        count: u32,
        predicated: bool,
    },
}

impl Header {
    pub fn decode(word: u32) -> Header {
        let count = ((word >> 16) & 0x3FFF) + 1;
        match word >> 30 {
            0 => Header::Type0 {
                base: word & 0x7FFF,
                count,
                one_register: word & 0x8000 != 0,
            },
            1 => Header::Type1 {
                first: word & 0x7FF,
                second: (word >> 11) & 0x7FF,
            },
            2 => Header::Type2,
            _ => Header::Type3 {
                opcode: ((word >> 8) & 0x7F) as u8,
                count,
                predicated: word & 1 != 0,
            },
        }
    }

    /// How many words follow the header.
    pub fn words(self) -> u32 {
        match self {
            Header::Type0 { count, .. } | Header::Type3 { count, .. } => count,
            Header::Type1 { .. } => 2,
            Header::Type2 => 0,
        }
    }
}

/// A type-3 NOP's header, for `payload` words after it.
pub const fn nop(payload: u32) -> u32 {
    0xC000_0000 | ((payload - 1) << 16) | ((opcode::NOP as u32) << 8)
}

/// The first payload word of the NOP that `VdSwap` writes, marking it for
/// the command processor as a swap: "SWAP". The words after it are the front
/// buffer's address, its width and its height.
pub const SWAP_MARKER: u32 = u32::from_be_bytes(*b"SWAP");

/// The type-3 commands the command processor knows.
pub mod opcode {
    pub const NOP: u8 = 0x10;
    pub const REG_RMW: u8 = 0x21;
    pub const DRAW_INDX: u8 = 0x22;
    pub const VIZ_QUERY: u8 = 0x23;
    pub const WAIT_FOR_IDLE: u8 = 0x26;
    pub const IM_LOAD: u8 = 0x27;
    pub const IM_LOAD_IMMEDIATE: u8 = 0x2B;
    pub const SET_CONSTANT: u8 = 0x2D;
    pub const LOAD_ALU_CONSTANT: u8 = 0x2F;
    pub const DRAW_INDX_2: u8 = 0x36;
    pub const INDIRECT_BUFFER_PFD: u8 = 0x37;
    pub const INVALIDATE_STATE: u8 = 0x3B;
    pub const WAIT_REG_MEM: u8 = 0x3C;
    pub const MEM_WRITE: u8 = 0x3D;
    pub const REG_TO_MEM: u8 = 0x3E;
    pub const INDIRECT_BUFFER: u8 = 0x3F;
    pub const COND_WRITE: u8 = 0x45;
    pub const EVENT_WRITE: u8 = 0x46;
    pub const ME_INIT: u8 = 0x48;
    /// Raises the command processor's interrupt on the CPUs in its one
    /// word's mask (bits 0-5).
    pub const INTERRUPT: u8 = 0x54;
    pub const SET_CONSTANT2: u8 = 0x55;
    pub const EVENT_WRITE_SHD: u8 = 0x58;
    /// Writes the screen extents of what was drawn: `{initiator,
    /// address}`.
    pub const EVENT_WRITE_EXT: u8 = 0x5A;
    /// Writes an occlusion query's sample counts, at its start and end:
    /// `{initiator}`.
    pub const EVENT_WRITE_ZPD: u8 = 0x5B;
    pub const CONTEXT_UPDATE: u8 = 0x5E;
    /// The halves of the 64-bit bin mask and select, as Xenia names them:
    /// one word each.
    pub const SET_BIN_MASK_LO: u8 = 0x60;
    pub const SET_BIN_MASK_HI: u8 = 0x61;
    pub const SET_BIN_SELECT_LO: u8 = 0x62;
    pub const SET_BIN_SELECT_HI: u8 = 0x63;
}

/// The byte order the GPU reads or writes a word of memory in, from the low
/// two bits of the address a packet gives (the GPU itself is little-endian).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Endian {
    /// Little-endian.
    None,
    /// Bytes swapped in each 16-bit half.
    Swap8In16,
    /// Bytes reversed: big-endian, as the CPU's own data.
    Swap8In32,
    /// The 16-bit halves swapped.
    Swap16In32,
}

impl Endian {
    pub fn from_bits(bits: u32) -> Endian {
        match bits & 3 {
            0 => Endian::None,
            1 => Endian::Swap8In16,
            2 => Endian::Swap8In32,
            _ => Endian::Swap16In32,
        }
    }

    /// The big-endian word to store in guest memory (as `store_u32` does)
    /// for the GPU to have written `value` in this order.
    pub fn write_guest(self, value: u32) -> u32 {
        match self {
            Endian::None => value.swap_bytes(),
            Endian::Swap8In16 => value.rotate_left(16),
            Endian::Swap8In32 => value,
            Endian::Swap16In32 => value.swap_bytes().rotate_left(16),
        }
    }

    /// The value the GPU reads in this order from a word of guest memory
    /// loaded big-endian (as `load_u32` does).
    pub fn read_guest(self, word: u32) -> u32 {
        match self {
            Endian::None => word.swap_bytes(),
            Endian::Swap8In16 => word.rotate_left(16),
            Endian::Swap8In32 => word,
            Endian::Swap16In32 => word.rotate_left(16).swap_bytes(),
        }
    }
}

/// A GPU memory address as packets give it: a physical address, with the
/// byte order in its low two bits.
pub fn split_address(word: u32) -> (u32, Endian) {
    (word & !3, Endian::from_bits(word))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headers_decode_as_direct3d_builds_them() {
        // From the ring setup: SCRATCH_ADDR, one register.
        assert_eq!(
            Header::decode(0x0000_01DD),
            Header::Type0 {
                base: 0x1DD,
                count: 1,
                one_register: false
            }
        );
        // COHER_SIZE_HOST and COHER_BASE_HOST.
        assert_eq!(Header::decode(0x0001_0A2F).words(), 2);
        // The segment's fence: EVENT_WRITE_SHD with 3 words.
        assert_eq!(
            Header::decode(0xC002_5800),
            Header::Type3 {
                opcode: opcode::EVENT_WRITE_SHD,
                count: 3,
                predicated: false
            }
        );
        // A predicated draw.
        assert_eq!(
            Header::decode(0xC001_2201),
            Header::Type3 {
                opcode: opcode::DRAW_INDX,
                count: 2,
                predicated: true
            }
        );
        assert_eq!(Header::decode(0x8000_0000), Header::Type2);
    }

    #[test]
    fn byte_orders_place_bytes_as_the_gpu_would() {
        let value = 0x1122_3344;
        let bytes = |endian: Endian| endian.write_guest(value).to_be_bytes();
        assert_eq!(bytes(Endian::None), [0x44, 0x33, 0x22, 0x11]);
        assert_eq!(bytes(Endian::Swap8In16), [0x33, 0x44, 0x11, 0x22]);
        assert_eq!(bytes(Endian::Swap8In32), [0x11, 0x22, 0x33, 0x44]);
        assert_eq!(bytes(Endian::Swap16In32), [0x22, 0x11, 0x44, 0x33]);
        for bits in 0..4 {
            let endian = Endian::from_bits(bits);
            assert_eq!(
                endian.read_guest(endian.write_guest(value)),
                value,
                "{endian:?}"
            );
        }
    }
}
