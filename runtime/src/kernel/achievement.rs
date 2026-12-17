//! XAM's achievements: what the title's are and which a player has
//! unlocked, as the game lists them through an enumerator. They come from
//! the title's XDBF and the unlocks database ([`crate::achievements`]).

use std::ops::Range;
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use super::abi::imports;
use super::enumerator::{Enumerator, Items};
use super::handles::Object;
use super::status::error;
use super::{time, user};
use crate::achievements::{self, Achievement};
use crate::memory::GuestMemory;

/// `XACHIEVEMENT_DETAILS`: `{u32 id, u32 label, u32 description, u32
/// unachieved (string pointers), u32 image ID, u32 gamerscore, FILETIME
/// unlock time, u32 flags}`.
mod details {
    pub const SIZE: u32 = 0x24;
    pub const ID: u32 = 0x00;
    pub const LABEL: u32 = 0x04;
    pub const DESCRIPTION: u32 = 0x08;
    pub const UNACHIEVED: u32 = 0x0C;
    pub const IMAGE_ID: u32 = 0x10;
    pub const GAMERSCORE: u32 = 0x14;
    /// High half first, as a big-endian u64.
    pub const UNLOCK_TIME: u32 = 0x18;
    pub const FLAGS: u32 = 0x20;
}

/// Room for each achievement's strings (UTF-16, each with its NUL), as
/// Xenia gives it, when the game asks for any.
const STRINGS_SIZE: u32 = 464;

/// In the detail flags the game asks for: which strings to fill in.
const WANT_LABEL: u32 = 0x1;
const WANT_DESCRIPTION: u32 = 0x2;
const WANT_UNACHIEVED: u32 = 0x4;
const WANT_STRINGS: u32 = WANT_LABEL | WANT_DESCRIPTION | WANT_UNACHIEVED;

/// `XACHIEVEMENT_DETAILS_ACHIEVED`, in an achievement's flags: the player
/// has it.
const ACHIEVED: u32 = 0x0002_0000;

/// The achievements a call lists: each with its unlock time (system time),
/// if the player has it.
struct AchievementItems {
    achievements: Vec<(&'static Achievement, Option<u64>)>,
    /// The detail flags the game asked for.
    flags: u32,
}

impl Items for AchievementItems {
    fn len(&self) -> usize {
        self.achievements.len()
    }

    /// Writes a call's details one after another, then their strings, as
    /// Xenia does: each achievement's in its own `STRINGS_SIZE` bytes,
    /// pointed to from its details. Too long a string is cut short.
    fn write(&self, mem: &GuestMemory, buffer: u32, _item_size: u32, range: Range<usize>) {
        let strings_start = buffer + range.len() as u32 * details::SIZE;
        for (i, &(achievement, unlocked)) in self.achievements[range].iter().enumerate() {
            let at = buffer + i as u32 * details::SIZE;
            let mut strings = StringSpace {
                next: strings_start + i as u32 * STRINGS_SIZE,
                end: strings_start + (i as u32 + 1) * STRINGS_SIZE,
            };
            let mut string = |want: u32, text: &str| {
                if self.flags & want != 0 {
                    strings.append(mem, text)
                } else {
                    0
                }
            };
            let label = string(WANT_LABEL, &achievement.label);
            let description = string(WANT_DESCRIPTION, &achievement.description);
            let unachieved = string(WANT_UNACHIEVED, &achievement.unachieved);

            mem.store_u32(at + details::ID, u32::from(achievement.id));
            mem.store_u32(at + details::LABEL, label);
            mem.store_u32(at + details::DESCRIPTION, description);
            mem.store_u32(at + details::UNACHIEVED, unachieved);
            mem.store_u32(at + details::IMAGE_ID, achievement.image_id);
            mem.store_u32(at + details::GAMERSCORE, u32::from(achievement.gamerscore));
            mem.store_u64(at + details::UNLOCK_TIME, unlocked.unwrap_or(0));
            let achieved = if unlocked.is_some() { ACHIEVED } else { 0 };
            mem.store_u32(at + details::FLAGS, achievement.flags | achieved);
        }
    }
}

/// Where an achievement's strings go next, up to `end`.
struct StringSpace {
    next: u32,
    end: u32,
}

impl StringSpace {
    /// Writes `text` as big-endian UTF-16 with its NUL, cut to fit, and
    /// returns its address; 0 if there is no room even for the NUL.
    fn append(&mut self, mem: &GuestMemory, text: &str) -> u32 {
        let room = ((self.end - self.next) / 2) as usize;
        if room == 0 {
            return 0;
        }
        let start = self.next;
        for unit in text.encode_utf16().take(room - 1).chain([0]) {
            mem.store_u16(self.next, unit);
            self.next += 2;
        }
        start
    }
}

/// The unlocks of player `xuid` in the title, as system time; none for a
/// player not signed in (XUID 0), or if the database cannot be read.
fn unlock_times(title_id: u32, xuid: u64) -> std::collections::HashMap<u16, u64> {
    if xuid == 0 {
        return Default::default();
    }
    match achievements::db::get().unlocked(title_id, xuid) {
        Ok(unlocked) => unlocked
            .into_iter()
            .map(|(id, at)| {
                (
                    id,
                    time::to_system_time(UNIX_EPOCH + Duration::from_secs(at)),
                )
            })
            .collect(),
        Err(err) => {
            eprintln!("warning: {err}; listing every achievement as locked");
            Default::default()
        }
    }
}

imports! {
    /// Makes an enumerator over title `title_id`'s achievements (0 for this
    /// title), from the `offset`th, handing out `count` a call, for player
    /// `xuid` (0 for the one on controller `user_index`): each with its
    /// details, the strings `flags` asks for, and whether the player has
    /// unlocked it, and when. Stores the buffer size a call needs at
    /// `buffer_size_ptr` and the handle at `handle_ptr`. Another title's
    /// achievements are not known: its list is empty.
    fn XamUserCreateAchievementEnumerator(
        cx,
        title_id: u32,
        user_index: u32,
        xuid: u64,
        flags: u32,
        offset: u32,
        count: u32,
        buffer_size_ptr: u32,
        handle_ptr: u32,
    ) -> u32 {
        if count == 0 || buffer_size_ptr == 0 || handle_ptr == 0 || user_index >= 4 {
            return error::INVALID_PARAMETER;
        }
        let title = achievements::get();
        let xuid = match xuid {
            0 if user::is_signed_in(user_index) => user::XUID,
            xuid => xuid,
        };
        let listed: Vec<_> = if title_id == 0 || title_id == title.id {
            let unlocked = unlock_times(title.id, xuid);
            title
                .achievements
                .iter()
                .skip(offset as usize)
                .map(|a| (a, unlocked.get(&a.id).copied()))
                .collect()
        } else {
            Vec::new()
        };

        let strings = if flags & WANT_STRINGS != 0 { STRINGS_SIZE } else { 0 };
        let enumerator = Enumerator::new(
            details::SIZE + strings,
            count,
            AchievementItems { achievements: listed, flags },
        );
        cx.mem.store_u32(buffer_size_ptr, enumerator.buffer_size());
        let handle = super::get().handles.insert(Object::Enumerator(Arc::new(enumerator)));
        cx.mem.store_u32(handle_ptr, handle);
        error::SUCCESS
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BUFFER: u32 = 0x1000_0000;

    fn achievement(id: u16, label: &str) -> &'static Achievement {
        Box::leak(Box::new(Achievement {
            id,
            label: label.into(),
            description: format!("Did {label}."),
            unachieved: format!("Do {label}."),
            image_id: 0x10 + u32::from(id),
            gamerscore: 20,
            flags: 0x9,
        }))
    }

    fn memory() -> GuestMemory {
        let mem = GuestMemory::reserve().unwrap();
        mem.commit(BUFFER, 0x1_0000).unwrap();
        mem
    }

    fn read_string(mem: &GuestMemory, mut address: u32) -> String {
        let mut units = Vec::new();
        loop {
            let unit = mem.load_u16(address);
            if unit == 0 {
                return String::from_utf16(&units).unwrap();
            }
            units.push(unit);
            address += 2;
        }
    }

    #[test]
    fn writes_details_and_whether_each_is_unlocked() {
        let mem = memory();
        let items = AchievementItems {
            achievements: vec![
                (achievement(1, "One"), Some(0x01DB_0000_0000_0000)),
                (achievement(2, "Two"), None),
            ],
            flags: 0x20,
        };
        items.write(&mem, BUFFER, details::SIZE, 0..2);

        assert_eq!(mem.load_u32(BUFFER + details::ID), 1);
        assert_eq!(mem.load_u32(BUFFER + details::IMAGE_ID), 0x11);
        assert_eq!(mem.load_u32(BUFFER + details::GAMERSCORE), 20);
        assert_eq!(
            mem.load_u64(BUFFER + details::UNLOCK_TIME),
            0x01DB_0000_0000_0000
        );
        assert_eq!(mem.load_u32(BUFFER + details::FLAGS), 0x9 | ACHIEVED);
        // No strings asked for: no pointers.
        assert_eq!(mem.load_u32(BUFFER + details::LABEL), 0);

        let second = BUFFER + details::SIZE;
        assert_eq!(mem.load_u32(second + details::ID), 2);
        assert_eq!(mem.load_u64(second + details::UNLOCK_TIME), 0);
        assert_eq!(mem.load_u32(second + details::FLAGS), 0x9);
    }

    #[test]
    fn strings_follow_the_details_each_in_its_own_room() {
        let mem = memory();
        let long = "x".repeat(400);
        let items = AchievementItems {
            achievements: vec![(achievement(1, "One"), None), (achievement(2, &long), None)],
            flags: WANT_LABEL | WANT_UNACHIEVED,
        };
        items.write(&mem, BUFFER, details::SIZE + STRINGS_SIZE, 0..2);

        let strings = BUFFER + 2 * details::SIZE;
        assert_eq!(mem.load_u32(BUFFER + details::LABEL), strings);
        assert_eq!(read_string(&mem, strings), "One");
        assert_eq!(mem.load_u32(BUFFER + details::DESCRIPTION), 0);
        let unachieved = mem.load_u32(BUFFER + details::UNACHIEVED);
        assert_eq!(read_string(&mem, unachieved), "Do One.");

        // The long label fills its room, NUL and all, leaving none for the
        // unachieved text.
        let second = BUFFER + details::SIZE;
        let label = mem.load_u32(second + details::LABEL);
        assert_eq!(label, strings + STRINGS_SIZE);
        assert_eq!(
            read_string(&mem, label).len(),
            (STRINGS_SIZE / 2 - 1) as usize
        );
        assert_eq!(mem.load_u32(second + details::UNACHIEVED), 0);
    }
}
