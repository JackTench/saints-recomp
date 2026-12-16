//! NTSTATUS values the kernel returns, and the Win32 errors they become.
//! XAM returns Win32 errors itself (see [`error`]).

use super::abi::imports;

/// Win32 error codes, which XAM's functions return (and store in an
/// overlapped request's result) rather than NTSTATUS values.
pub mod error {
    pub const SUCCESS: u32 = 0;
    pub const INVALID_HANDLE: u32 = 6;
    pub const NO_MORE_FILES: u32 = 18;
    pub const INVALID_PARAMETER: u32 = 87;
    pub const INSUFFICIENT_BUFFER: u32 = 122;
    /// The request was taken; its overlapped block has the result.
    pub const IO_PENDING: u32 = 997;
    pub const DEVICE_NOT_CONNECTED: u32 = 1167;
    pub const NOT_FOUND: u32 = 1168;
    pub const NO_SUCH_USER: u32 = 1317;
}

/// HRESULTs, which some XAM functions return instead: the game's wrappers
/// take a negative one's low 16 bits as the Win32 error.
pub mod hresult {
    pub const S_OK: u32 = 0;
    /// `HRESULT_FROM_WIN32(ERROR_INVALID_PARAMETER)`.
    pub const E_INVALIDARG: u32 = from_win32(super::error::INVALID_PARAMETER);

    /// `HRESULT_FROM_WIN32`: a Win32 error as a failure HRESULT.
    pub const fn from_win32(error: u32) -> u32 {
        if error == 0 {
            S_OK
        } else {
            0x8007_0000 | (error & 0xFFFF)
        }
    }
}

pub const SUCCESS: u32 = 0x0000_0000;
/// A wait's first object was signalled; `WAIT_0 + n` for object `n`.
pub const WAIT_0: u32 = 0x0000_0000;
pub const TIMEOUT: u32 = 0x0000_0102;
pub const PENDING: u32 = 0x0000_0103;
pub const BUFFER_OVERFLOW: u32 = 0x8000_0005;
pub const NO_MORE_FILES: u32 = 0x8000_0006;
pub const UNSUCCESSFUL: u32 = 0xC000_0001;
pub const NOT_IMPLEMENTED: u32 = 0xC000_0002;
pub const INVALID_INFO_CLASS: u32 = 0xC000_0003;
pub const INFO_LENGTH_MISMATCH: u32 = 0xC000_0004;
pub const INVALID_HANDLE: u32 = 0xC000_0008;
pub const INVALID_PARAMETER: u32 = 0xC000_000D;
pub const NO_SUCH_FILE: u32 = 0xC000_000F;
pub const INVALID_DEVICE_REQUEST: u32 = 0xC000_0010;
pub const END_OF_FILE: u32 = 0xC000_0011;
pub const NO_MEMORY: u32 = 0xC000_0017;
pub const ACCESS_DENIED: u32 = 0xC000_0022;
pub const BUFFER_TOO_SMALL: u32 = 0xC000_0023;
pub const OBJECT_TYPE_MISMATCH: u32 = 0xC000_0024;
pub const OBJECT_NAME_INVALID: u32 = 0xC000_0033;
pub const OBJECT_NAME_NOT_FOUND: u32 = 0xC000_0034;
pub const OBJECT_NAME_COLLISION: u32 = 0xC000_0035;
pub const OBJECT_PATH_NOT_FOUND: u32 = 0xC000_003A;
pub const OBJECT_PATH_SYNTAX_BAD: u32 = 0xC000_003B;
pub const MUTANT_NOT_OWNED: u32 = 0xC000_0046;
pub const SEMAPHORE_LIMIT_EXCEEDED: u32 = 0xC000_0047;
pub const DISK_FULL: u32 = 0xC000_007F;
pub const MEMORY_NOT_ALLOCATED: u32 = 0xC000_00A0;
pub const MEDIA_WRITE_PROTECTED: u32 = 0xC000_00A2;
pub const FILE_IS_A_DIRECTORY: u32 = 0xC000_00BA;
pub const DIRECTORY_NOT_EMPTY: u32 = 0xC000_0101;
pub const NOT_A_DIRECTORY: u32 = 0xC000_0103;

/// The Win32 error a status becomes, for `GetLastError`.
fn dos_error(status: u32) -> Option<u32> {
    // A Win32 error wrapped in an HRESULT-style status is that error.
    if matches!(status & 0xFFFF_0000, 0x8007_0000 | 0xC007_0000) {
        return Some(status & 0xFFFF);
    }
    Some(match status {
        SUCCESS => 0,
        PENDING => 997,                  // ERROR_IO_PENDING
        TIMEOUT => 1460,                 // ERROR_TIMEOUT
        MUTANT_NOT_OWNED => 288,         // ERROR_NOT_OWNER
        SEMAPHORE_LIMIT_EXCEEDED => 298, // ERROR_TOO_MANY_POSTS
        BUFFER_OVERFLOW => 234,          // ERROR_MORE_DATA
        NO_MORE_FILES => 18,             // ERROR_NO_MORE_FILES
        UNSUCCESSFUL => 31,              // ERROR_GEN_FAILURE
        NOT_IMPLEMENTED => 1,            // ERROR_INVALID_FUNCTION
        INVALID_INFO_CLASS => 87,        // ERROR_INVALID_PARAMETER
        INFO_LENGTH_MISMATCH => 24,      // ERROR_BAD_LENGTH
        INVALID_HANDLE => 6,             // ERROR_INVALID_HANDLE
        INVALID_PARAMETER => 87,         // ERROR_INVALID_PARAMETER
        NO_SUCH_FILE => 2,               // ERROR_FILE_NOT_FOUND
        INVALID_DEVICE_REQUEST => 1,     // ERROR_INVALID_FUNCTION
        END_OF_FILE => 38,               // ERROR_HANDLE_EOF
        NO_MEMORY => 8,                  // ERROR_NOT_ENOUGH_MEMORY
        ACCESS_DENIED => 5,              // ERROR_ACCESS_DENIED
        BUFFER_TOO_SMALL => 122,         // ERROR_INSUFFICIENT_BUFFER
        OBJECT_TYPE_MISMATCH => 6,       // ERROR_INVALID_HANDLE
        OBJECT_NAME_INVALID => 123,      // ERROR_INVALID_NAME
        OBJECT_NAME_NOT_FOUND => 2,      // ERROR_FILE_NOT_FOUND
        OBJECT_NAME_COLLISION => 183,    // ERROR_ALREADY_EXISTS
        OBJECT_PATH_NOT_FOUND => 3,      // ERROR_PATH_NOT_FOUND
        OBJECT_PATH_SYNTAX_BAD => 161,   // ERROR_BAD_PATHNAME
        DISK_FULL => 112,                // ERROR_DISK_FULL
        MEMORY_NOT_ALLOCATED => 487,     // ERROR_INVALID_ADDRESS
        MEDIA_WRITE_PROTECTED => 19,     // ERROR_WRITE_PROTECT
        FILE_IS_A_DIRECTORY => 5,        // ERROR_ACCESS_DENIED
        DIRECTORY_NOT_EMPTY => 145,      // ERROR_DIR_NOT_EMPTY
        NOT_A_DIRECTORY => 267,          // ERROR_DIRECTORY
        _ => return None,
    })
}

imports! {
    fn RtlNtStatusToDosError(cx, status: u32) -> u32 {
        dos_error(status).unwrap_or_else(|| {
            eprintln!("warning: RtlNtStatusToDosError: no Win32 error for status {status:#010X}");
            317 // ERROR_MR_MID_NOT_FOUND, as the console's kernel answers
        })
    }
}
