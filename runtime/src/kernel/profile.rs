//! Profile settings: the signed-in player's preferences (inverted look,
//! vibration, difficulty, ...) that XAM keeps in their profile, and data a
//! title stores there itself. Values are Xenia's defaults, fixed: writing
//! settings is not supported yet, and the title's own data is never set.

use super::abi::imports;
use super::overlapped;
use super::status::error;
use super::user;
use crate::memory::GuestMemory;

/// A setting's value.
#[derive(Clone, Copy)]
enum Value {
    Int32(i32),
    Float(f32),
    String(&'static str),
    /// Not set: the title's own data (`XPROFILE_TITLE_SPECIFIC1..3`), which
    /// it has not written.
    Unset,
}

/// The settings a profile has, by ID, with Xenia's defaults.
const SETTINGS: &[(u32, Value)] = &[
    (0x1004_0002, Value::Int32(0)),    // XPROFILE_GAMER_YAXIS_INVERSION
    (0x1004_0003, Value::Int32(3)),    // XPROFILE_OPTION_CONTROLLER_VIBRATION
    (0x1004_0004, Value::Int32(0)),    // XPROFILE_GAMERCARD_ZONE
    (0x1004_0005, Value::Int32(0)),    // XPROFILE_GAMERCARD_REGION
    (0x1004_0006, Value::Int32(0xFA)), // XPROFILE_GAMERCARD_CRED
    (0x5004_000B, Value::Float(0.0)),  // XPROFILE_GAMERCARD_REP
    (0x1004_000C, Value::Int32(0)),    // XPROFILE_OPTION_VOICE_MUTED
    (0x1004_000D, Value::Int32(0)),    // XPROFILE_OPTION_VOICE_THRU_SPEAKERS
    (0x1004_000E, Value::Int32(0x64)), // XPROFILE_OPTION_VOICE_VOLUME
    (0x402C_0011, Value::String("")),  // XPROFILE_GAMERCARD_MOTTO
    (0x1004_0012, Value::Int32(1)),    // XPROFILE_GAMERCARD_TITLES_PLAYED
    (0x1004_0013, Value::Int32(0)),    // XPROFILE_GAMERCARD_ACHIEVEMENTS_EARNED
    (0x1004_0015, Value::Int32(0)),    // XPROFILE_GAMER_DIFFICULTY
    (0x1004_0018, Value::Int32(0)),    // XPROFILE_GAMER_CONTROL_SENSITIVITY
    (0x1004_001D, Value::Int32(0xFFFF_0000u32 as i32)), // preferred color 1
    (0x1004_001E, Value::Int32(0xFF00_FF00u32 as i32)), // preferred color 2
    (0x1004_0022, Value::Int32(1)),    // XPROFILE_GAMER_ACTION_AUTO_AIM
    (0x1004_0023, Value::Int32(0)),    // XPROFILE_GAMER_ACTION_AUTO_CENTER
    (0x1004_0024, Value::Int32(0)),    // XPROFILE_GAMER_ACTION_MOVEMENT_CONTROL
    (0x1004_0026, Value::Int32(0)),    // XPROFILE_GAMER_RACE_TRANSMISSION
    (0x1004_0027, Value::Int32(0)),    // XPROFILE_GAMER_RACE_CAMERA_LOCATION
    (0x1004_0028, Value::Int32(0)),    // XPROFILE_GAMER_RACE_BRAKE_CONTROL
    (0x1004_0029, Value::Int32(0)),    // XPROFILE_GAMER_RACE_ACCELERATOR_CONTROL
    (0x1004_0038, Value::Int32(0)),    // XPROFILE_GAMERCARD_TITLE_CRED_EARNED
    (0x1004_0039, Value::Int32(0)),    // XPROFILE_GAMERCARD_TITLE_ACHIEVEMENTS_EARNED
    (0x4064_000F, Value::String("gamercard_picture_key")), // XPROFILE_GAMERCARD_PICTURE_KEY
    (0x63E8_3FFF, Value::Unset),       // XPROFILE_TITLE_SPECIFIC1
    (0x63E8_3FFE, Value::Unset),       // XPROFILE_TITLE_SPECIFIC2
    (0x63E8_3FFD, Value::Unset),       // XPROFILE_TITLE_SPECIFIC3
];

/// Setting types, in a setting ID's top 4 bits and its data's type byte.
mod kind {
    pub const INT32: u8 = 1;
    pub const WSTRING: u8 = 4;
    pub const FLOAT: u8 = 5;
    pub const BINARY: u8 = 6;
}

/// A setting ID's type.
fn type_of(id: u32) -> u8 {
    (id >> 28) as u8
}

/// The most data a setting ID's value can have, in bytes, kept after the
/// entries for strings and binary data.
fn data_size(id: u32) -> u32 {
    match type_of(id) {
        kind::WSTRING | kind::BINARY => (id >> 16) & 0xFFF,
        _ => 0,
    }
}

/// `XUSER_READ_PROFILE_SETTINGS`: the count, then a pointer to the entries.
const HEADER_SIZE: u32 = 8;

/// `XUSER_PROFILE_SETTING`: 32-bit big-endian fields.
mod entry {
    pub const SIZE: u32 = 0x28;
    /// Where the value is from: 0 not set, 1 the profile, 2 the title.
    pub const SOURCE: u32 = 0x00;
    /// The controller, or (when asked for by XUID) the 64-bit XUID.
    pub const USER: u32 = 0x08;
    pub const ID: u32 = 0x10;
    /// u8: the value's type.
    pub const TYPE: u32 = 0x18;
    /// The value; for strings and binary data, its size in bytes, then a
    /// pointer to it.
    pub const VALUE: u32 = 0x20;
    pub const DATA_POINTER: u32 = 0x24;
}

/// Where a setting's value comes from, for its entry.
const SOURCE_UNSET: u32 = 0;
const SOURCE_PROFILE: u32 = 1;
const SOURCE_TITLE: u32 = 2;

/// Whether a setting ID is the title's own data.
fn is_title_specific(id: u32) -> bool {
    id & 0x3F00 == 0x3F00
}

/// Writes the entry for setting `id` at `address`, its string data (if any)
/// at `*data`, which it moves past it.
fn write_entry(mem: &GuestMemory, address: u32, id: u32, user: Option<u32>, data: &mut u32) {
    let value = SETTINGS
        .iter()
        .find(|(known, _)| *known == id)
        .map(|(_, v)| *v);
    mem.fill(address, entry::SIZE, 0);
    match user {
        Some(index) => mem.store_u32(address + entry::USER, index),
        None => mem.store_u64(address + entry::USER, user::XUID),
    }
    mem.store_u32(address + entry::ID, id);
    let source = match value {
        None | Some(Value::Unset) => SOURCE_UNSET,
        Some(_) if is_title_specific(id) => SOURCE_TITLE,
        Some(_) => SOURCE_PROFILE,
    };
    mem.store_u32(address + entry::SOURCE, source);
    match value {
        Some(Value::Int32(v)) => {
            mem.store_u8(address + entry::TYPE, kind::INT32);
            mem.store_u32(address + entry::VALUE, v as u32);
        }
        Some(Value::Float(v)) => {
            mem.store_u8(address + entry::TYPE, kind::FLOAT);
            mem.store_u32(address + entry::VALUE, v.to_bits());
        }
        Some(Value::String(text)) => {
            mem.store_u8(address + entry::TYPE, kind::WSTRING);
            // Big-endian UTF-16 with a terminator; an empty one has no data.
            if !text.is_empty() {
                let units: Vec<u16> = text.encode_utf16().chain([0]).collect();
                for (i, unit) in units.iter().enumerate() {
                    mem.store_u16(*data + i as u32 * 2, *unit);
                }
                let size = units.len() as u32 * 2;
                mem.store_u32(address + entry::VALUE, size);
                mem.store_u32(address + entry::DATA_POINTER, *data);
                *data += size;
            }
        }
        None | Some(Value::Unset) => {}
    }
}

imports! {
    /// Reads `setting_count` settings (IDs at `setting_ids`) of the player on
    /// controller `user_index`, or of the `xuid_count` players at `xuids`,
    /// into `buffer`: an `XUSER_READ_PROFILE_SETTINGS` header, an entry per
    /// setting and player, then string data. With no buffer, or too small a
    /// one, stores the size needed at `buffer_size_ptr` (if it held 0) and
    /// returns `ERROR_INSUFFICIENT_BUFFER`. `title_id` 0 is the game; the
    /// title's own data is never set, so whose it is does not matter.
    fn XamUserReadProfileSettings(
        cx,
        title_id: u32,
        user_index: u32,
        xuid_count: u32,
        xuids: u32,
        setting_count: u32,
        setting_ids: u32,
        buffer_size_ptr: u32,
        buffer: u32,
        overlapped: u32,
    ) -> u32 {
        const NAME: &str = "XamUserReadProfileSettings";
        if !(1..=32).contains(&setting_count) || buffer_size_ptr == 0 {
            return error::INVALID_PARAMETER;
        }
        let buffer_size = cx.mem.load_u32(buffer_size_ptr);
        if buffer_size != 0 && buffer == 0 {
            return error::INVALID_PARAMETER;
        }
        let ids: Vec<u32> = (0..setting_count)
            .map(|i| cx.mem.load_u32(setting_ids + i * 4))
            .collect();
        if let Some(id) = ids.iter().find(|id| !SETTINGS.iter().any(|(known, _)| known == *id)) {
            eprintln!(
                "error: {NAME} of setting {id:#010X}, which the runtime has no value for, \
                 called from {:#010X}",
                cx.ctx.lr as u32
            );
            std::process::abort();
        }
        if xuid_count > 1 {
            eprintln!(
                "error: {NAME} for {xuid_count} players, which is not supported yet, \
                 called from {:#010X}",
                cx.ctx.lr as u32
            );
            std::process::abort();
        }
        let players = xuid_count.max(1);

        let entries_size = HEADER_SIZE + entry::SIZE * setting_count * players;
        let data_needed: u32 = ids.iter().map(|&id| data_size(id)).sum::<u32>() * players;
        let needed = entries_size + data_needed;
        if buffer == 0 || buffer_size < needed {
            if buffer_size == 0 {
                cx.mem.store_u32(buffer_size_ptr, needed);
            }
            return error::INSUFFICIENT_BUFFER;
        }

        let signed_in = if xuid_count == 0 {
            user::is_signed_in(user_index)
        } else {
            user::is_signed_in(0) && cx.mem.load_u64(xuids) == user::XUID
        };
        if !signed_in {
            return overlapped::finish(cx, NAME, overlapped, error::NO_SUCH_USER);
        }

        let entries = buffer + HEADER_SIZE;
        cx.mem.store_u32(buffer, setting_count);
        cx.mem.store_u32(buffer + 4, entries);
        let user = (xuid_count == 0).then_some(user_index);
        let mut data = buffer + entries_size;
        for (i, &id) in ids.iter().enumerate() {
            write_entry(cx.mem, entries + i as u32 * entry::SIZE, id, user, &mut data);
        }
        overlapped::finish(cx, NAME, overlapped, error::SUCCESS)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_give_their_type_and_data_size() {
        assert_eq!(
            (type_of(0x1004_0002), data_size(0x1004_0002)),
            (kind::INT32, 0)
        );
        assert_eq!(
            (type_of(0x402C_0011), data_size(0x402C_0011)),
            (kind::WSTRING, 0x2C)
        );
        assert_eq!(
            (type_of(0x63E8_3FFF), data_size(0x63E8_3FFF)),
            (kind::BINARY, 0x3E8)
        );
        assert!(is_title_specific(0x63E8_3FFD));
        assert!(!is_title_specific(0x1004_0002));
    }

    #[test]
    fn entries_hold_values_and_strings_follow_them() {
        let mem = GuestMemory::reserve().unwrap();
        const ENTRY: u32 = 0x10_0000;
        mem.commit(ENTRY, 0x1000).unwrap();
        let start = ENTRY + 0x100;
        let mut data = start;

        write_entry(&mem, ENTRY, 0x1004_0003, Some(0), &mut data);
        assert_eq!(mem.load_u32(ENTRY + entry::SOURCE), SOURCE_PROFILE);
        assert_eq!(mem.load_u32(ENTRY + entry::USER), 0);
        assert_eq!(mem.load_u32(ENTRY + entry::ID), 0x1004_0003);
        assert_eq!(mem.load_u8(ENTRY + entry::TYPE), kind::INT32);
        assert_eq!(mem.load_u32(ENTRY + entry::VALUE), 3);
        assert_eq!(data, start);

        write_entry(&mem, ENTRY, 0x4064_000F, None, &mut data);
        assert_eq!(mem.load_u64(ENTRY + entry::USER), user::XUID);
        assert_eq!(mem.load_u8(ENTRY + entry::TYPE), kind::WSTRING);
        let size = "gamercard_picture_key".len() as u32 * 2 + 2;
        assert_eq!(mem.load_u32(ENTRY + entry::VALUE), size);
        assert_eq!(mem.load_u32(ENTRY + entry::DATA_POINTER), start);
        assert_eq!(mem.load_u16(start), u16::from(b'g'));
        assert_eq!(mem.load_u16(start + size - 2), 0);
        assert_eq!(data, start + size);

        // The title's own data is not set: the entry says so, and has no value.
        write_entry(&mem, ENTRY, 0x63E8_3FFF, Some(0), &mut data);
        assert_eq!(mem.load_u32(ENTRY + entry::SOURCE), SOURCE_UNSET);
        assert_eq!(mem.load_u8(ENTRY + entry::TYPE), 0);
        assert_eq!(mem.load_u32(ENTRY + entry::VALUE), 0);
    }
}
