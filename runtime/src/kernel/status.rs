//! NTSTATUS values the kernel returns.

pub const SUCCESS: u32 = 0x0000_0000;
pub const INVALID_PARAMETER: u32 = 0xC000_000D;
pub const NO_MEMORY: u32 = 0xC000_0017;
pub const ACCESS_DENIED: u32 = 0xC000_0022;
pub const MEMORY_NOT_ALLOCATED: u32 = 0xC000_00A0;
