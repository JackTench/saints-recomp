//! What the console's loader does between loading the image and running its
//! entry point: describe the module to the kernel, and resolve the image's
//! import records.

use std::collections::HashMap;
use std::io;

use super::{Kernel, Module, variables};

/// Loader data for a module (`LDR_DATA_TABLE_ENTRY`): what a module handle
/// points at.
mod ldr {
    pub const SIZE: u32 = 0x60;
    pub const DLL_BASE: u32 = 0x18;
    pub const IMAGE_BASE: u32 = 0x1C;
    pub const IMAGE_SIZE: u32 = 0x20;
    pub const ENTRY_POINT: u32 = 0x3C;
    /// The XEX header in guest memory (the game reads this one itself).
    pub const XEX_HEADER_BASE: u32 = 0x58;
}

/// Import record types: the top byte of a record's initial value.
const RECORD_VARIABLE: u32 = 0;
const RECORD_THUNK: u32 = 1;

/// Puts the XEX header and the module's loader data in guest memory.
pub fn describe_module(kernel: &Kernel) -> io::Result<Module> {
    let mem = &kernel.memory;
    let xex = &kernel.xex;

    let header = kernel.system.alloc(mem, xex.header.len() as u32, 0)?;
    mem.write_bytes(header, &xex.header);

    let handle = kernel.system.alloc(mem, ldr::SIZE, 0)?;
    mem.store_u32(handle + ldr::DLL_BASE, xex.image_base);
    mem.store_u32(handle + ldr::IMAGE_BASE, xex.image_base);
    mem.store_u32(handle + ldr::IMAGE_SIZE, crate::layout::PPC_IMAGE_SIZE);
    mem.store_u32(handle + ldr::ENTRY_POINT, xex.entry_point);
    mem.store_u32(handle + ldr::XEX_HEADER_BASE, header);

    Ok(Module { handle, header })
}

/// Resolves every import record in the image. Function imports need nothing
/// for the recompiled code, which calls `__imp__Name` instead of the thunk,
/// but their address slots get the thunk's address, as on the console, for
/// any code that reads them. Variable imports get the address of the
/// kernel's variable (kernel/variables.rs).
pub fn resolve_imports(kernel: &'static Kernel) -> io::Result<()> {
    let mem = &kernel.memory;
    for (index, library) in kernel.xex.import_libraries.iter().enumerate() {
        // Each record starts as type << 24 | library << 16 | ordinal.
        let decode = |address: u32| {
            let value = mem.load_u32(address);
            if (value >> 16) & 0xFF != index as u32 {
                return Err(invalid(format!(
                    "{} import record at {address:#010X} is {value:#010X}: not one of this library's",
                    library.name
                )));
            }
            Ok((value >> 24, (value & 0xFFFF) as u16))
        };

        let mut thunks = HashMap::new();
        let mut slots = Vec::new();
        for &address in &library.records {
            match decode(address)? {
                (RECORD_THUNK, ordinal) => {
                    thunks.insert(ordinal, address);
                }
                (RECORD_VARIABLE, ordinal) => slots.push((address, ordinal)),
                (kind, _) => {
                    return Err(invalid(format!(
                        "{} import record at {address:#010X} has unknown type {kind}",
                        library.name
                    )));
                }
            }
        }

        for (slot, ordinal) in slots {
            let value = match thunks.get(&ordinal) {
                Some(&thunk) => thunk,
                None => variables::create(kernel, library, ordinal)?,
            };
            mem.store_u32(slot, value);
        }
    }
    Ok(())
}

fn invalid(message: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
