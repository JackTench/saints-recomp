//! XDBF, the database a title carries in its image (as the resource named
//! by its title ID) for the dashboard and Live: its achievements, the
//! strings they use in each language, and their icons.
//!
//! The file is a header, a table of entries, a free-space table, then the
//! entries' data. Each entry is a section, found by namespace and ID:
//! metadata sections (achievements `XACH`, string settings `XSTC`, ...), PNG
//! images, and one string table per language. Everything is big-endian.

use std::collections::HashMap;
use std::io;

const MAGIC: &[u8; 4] = b"XDBF";

/// `{magic, version, entry table length, entry count, free table length,
/// free count}`, 32 bits each.
const HEADER_SIZE: usize = 24;
/// `{u16 namespace, u64 id, u32 offset, u32 size}`.
const ENTRY_SIZE: usize = 18;
/// `{u32 offset, u32 size}`.
const FREE_ENTRY_SIZE: usize = 8;

/// What a section is.
pub mod namespace {
    pub const METADATA: u16 = 1;
    #[allow(dead_code, reason = "the icons are not used yet")]
    pub const IMAGE: u16 = 2;
    pub const STRING_TABLE: u16 = 3;
}

/// Metadata section IDs: their magic, as a number.
mod section {
    pub const ACHIEVEMENTS: u64 = 0x5841_4348; // XACH
    pub const STRING_SETTINGS: u64 = 0x5853_5443; // XSTC
}

/// Each metadata section and string table starts with `{magic, version,
/// size}`, 32 bits each, then a u16 count of what follows.
const LIST_HEADER_SIZE: usize = 14;

/// An `XACH` entry: `{u16 id, u16 label string, u16 description string, u16
/// unachieved string, u32 image, u16 gamerscore, u16, u32 flags, u32[4]}`.
const ACHIEVEMENT_SIZE: usize = 0x24;

/// The string ID of the title's name.
pub const TITLE_NAME_STRING: u16 = 0x8000;

/// An achievement as the XDBF defines it: its text is in the string tables,
/// by ID.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AchievementEntry {
    pub id: u16,
    pub label_id: u16,
    pub description_id: u16,
    pub unachieved_id: u16,
    pub image_id: u32,
    pub gamerscore: u16,
    pub flags: u32,
}

struct Entry {
    namespace: u16,
    id: u64,
    offset: usize,
    size: usize,
}

pub struct Xdbf {
    data: Vec<u8>,
    entries: Vec<Entry>,
    /// Where the entries' data starts.
    data_start: usize,
}

impl Xdbf {
    pub fn parse(data: Vec<u8>) -> io::Result<Xdbf> {
        if data.get(..4) != Some(MAGIC.as_slice()) {
            return Err(invalid("not an XDBF".into()));
        }
        let entry_table_length = be32(&data, 8)? as usize;
        let entry_count = be32(&data, 12)? as usize;
        let free_table_length = be32(&data, 16)? as usize;
        if entry_count > entry_table_length {
            return Err(invalid(format!(
                "{entry_count} entries in a table of {entry_table_length}"
            )));
        }
        let data_start =
            HEADER_SIZE + entry_table_length * ENTRY_SIZE + free_table_length * FREE_ENTRY_SIZE;
        let mut entries = Vec::with_capacity(entry_count);
        for i in 0..entry_count {
            let at = HEADER_SIZE + i * ENTRY_SIZE;
            let entry = Entry {
                namespace: be16(&data, at)?,
                id: be64(&data, at + 2)?,
                offset: be32(&data, at + 10)? as usize,
                size: be32(&data, at + 14)? as usize,
            };
            if data_start + entry.offset + entry.size > data.len() {
                return Err(invalid(format!(
                    "section {}:{:#X} runs past the end",
                    entry.namespace, entry.id
                )));
            }
            entries.push(entry);
        }
        Ok(Xdbf {
            data,
            entries,
            data_start,
        })
    }

    /// The data of section `id` in `namespace`, if there is one.
    pub fn section(&self, namespace: u16, id: u64) -> Option<&[u8]> {
        self.entries
            .iter()
            .find(|e| e.namespace == namespace && e.id == id)
            .map(|e| &self.data[self.data_start + e.offset..][..e.size])
    }

    /// The achievements, in the order the title lists them; none if it has
    /// no achievement section.
    pub fn achievements(&self) -> io::Result<Vec<AchievementEntry>> {
        let Some(data) = self.section(namespace::METADATA, section::ACHIEVEMENTS) else {
            return Ok(Vec::new());
        };
        let count = list_count(data, b"XACH")?;
        (0..count)
            .map(|i| {
                let at = LIST_HEADER_SIZE + i * ACHIEVEMENT_SIZE;
                if at + ACHIEVEMENT_SIZE > data.len() {
                    return Err(invalid(format!("achievement {i} runs past its section")));
                }
                Ok(AchievementEntry {
                    id: be16(data, at)?,
                    label_id: be16(data, at + 2)?,
                    description_id: be16(data, at + 4)?,
                    unachieved_id: be16(data, at + 6)?,
                    image_id: be32(data, at + 8)?,
                    gamerscore: be16(data, at + 12)?,
                    flags: be32(data, at + 16)?,
                })
            })
            .collect()
    }

    /// The language the title's strings fall back to, from its string
    /// settings; English (1) if it has none.
    pub fn default_language(&self) -> u32 {
        self.section(namespace::METADATA, section::STRING_SETTINGS)
            .and_then(|data| be32(data, 12).ok())
            .unwrap_or(1)
    }

    /// The string table for `language` (`XC_LANGUAGE_*`), by string ID, if
    /// the title has one.
    pub fn strings(&self, language: u32) -> io::Result<Option<HashMap<u16, String>>> {
        let Some(data) = self.section(namespace::STRING_TABLE, u64::from(language)) else {
            return Ok(None);
        };
        let count = list_count(data, b"XSTR")?;
        let mut strings = HashMap::with_capacity(count);
        let mut at = LIST_HEADER_SIZE;
        for _ in 0..count {
            let id = be16(data, at)?;
            let length = be16(data, at + 2)? as usize;
            let text = data
                .get(at + 4..at + 4 + length)
                .ok_or_else(|| invalid(format!("string {id:#X} runs past its table")))?;
            strings.insert(id, String::from_utf8_lossy(text).into_owned());
            at += 4 + length;
        }
        Ok(Some(strings))
    }
}

/// The count after a list section's header, checking its magic.
fn list_count(data: &[u8], magic: &[u8; 4]) -> io::Result<usize> {
    if data.get(..4) != Some(magic.as_slice()) {
        return Err(invalid(format!(
            "a {} section without its magic",
            String::from_utf8_lossy(magic)
        )));
    }
    Ok(be16(data, 12)? as usize)
}

fn be16(data: &[u8], at: usize) -> io::Result<u16> {
    Ok(u16::from_be_bytes(bytes(data, at)?))
}

fn be32(data: &[u8], at: usize) -> io::Result<u32> {
    Ok(u32::from_be_bytes(bytes(data, at)?))
}

fn be64(data: &[u8], at: usize) -> io::Result<u64> {
    Ok(u64::from_be_bytes(bytes(data, at)?))
}

fn bytes<const N: usize>(data: &[u8], at: usize) -> io::Result<[u8; N]> {
    data.get(at..at + N)
        .map(|b| b.try_into().unwrap())
        .ok_or_else(|| invalid(format!("a read at {at:#X} runs past the end")))
}

fn invalid(message: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("XDBF: {message}"))
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// Builds an XDBF of `sections`, `(namespace, id, data)`, with room
    /// for one more entry and an empty free table, as titles leave them.
    pub fn build(sections: &[(u16, u64, Vec<u8>)]) -> Vec<u8> {
        let table_length = sections.len() + 1;
        let mut out = Vec::new();
        out.extend_from_slice(MAGIC);
        for value in [0x1_0000, table_length, sections.len(), 1, 0] {
            out.extend_from_slice(&(value as u32).to_be_bytes());
        }
        let mut offset = 0u32;
        for (namespace, id, data) in sections {
            out.extend_from_slice(&namespace.to_be_bytes());
            out.extend_from_slice(&id.to_be_bytes());
            out.extend_from_slice(&offset.to_be_bytes());
            out.extend_from_slice(&(data.len() as u32).to_be_bytes());
            offset += data.len() as u32;
        }
        out.resize(out.len() + ENTRY_SIZE + FREE_ENTRY_SIZE, 0);
        for (_, _, data) in sections {
            out.extend_from_slice(data);
        }
        out
    }

    /// A list section: `magic`, a version, its size, then `count` and `body`.
    pub fn list(magic: &[u8; 4], count: u16, body: &[u8]) -> Vec<u8> {
        let mut out = magic.to_vec();
        out.extend_from_slice(&1u32.to_be_bytes());
        out.extend_from_slice(&((LIST_HEADER_SIZE + body.len()) as u32).to_be_bytes());
        out.extend_from_slice(&count.to_be_bytes());
        out.extend_from_slice(body);
        out
    }

    pub fn achievement(id: u16, strings: [u16; 3], gamerscore: u16, flags: u32) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&id.to_be_bytes());
        for string in strings {
            out.extend_from_slice(&string.to_be_bytes());
        }
        out.extend_from_slice(&(id as u32 + 0x10).to_be_bytes());
        out.extend_from_slice(&gamerscore.to_be_bytes());
        out.extend_from_slice(&0u16.to_be_bytes());
        out.extend_from_slice(&flags.to_be_bytes());
        out.resize(ACHIEVEMENT_SIZE, 0);
        out
    }

    pub fn strings(entries: &[(u16, &str)]) -> Vec<u8> {
        let mut body = Vec::new();
        for (id, text) in entries {
            body.extend_from_slice(&id.to_be_bytes());
            body.extend_from_slice(&(text.len() as u16).to_be_bytes());
            body.extend_from_slice(text.as_bytes());
        }
        list(b"XSTR", entries.len() as u16, &body)
    }

    #[test]
    fn reads_achievements_and_strings() {
        let achievements = [
            achievement(1, [1, 2, 3], 40, 9),
            achievement(7, [4, 5, 6], 10, 1),
        ];
        let xdbf = Xdbf::parse(build(&[
            (
                namespace::METADATA,
                section::ACHIEVEMENTS,
                list(b"XACH", 2, &achievements.concat()),
            ),
            (
                namespace::STRING_TABLE,
                3,
                strings(&[(1, "Erster"), (0x8000, "Spiel")]),
            ),
        ]))
        .unwrap();

        let entries = xdbf.achievements().unwrap();
        assert_eq!(
            entries[1],
            AchievementEntry {
                id: 7,
                label_id: 4,
                description_id: 5,
                unachieved_id: 6,
                image_id: 0x17,
                gamerscore: 10,
                flags: 1,
            }
        );
        assert_eq!(entries.len(), 2);

        let german = xdbf.strings(3).unwrap().unwrap();
        assert_eq!(german[&1], "Erster");
        assert_eq!(german[&TITLE_NAME_STRING], "Spiel");
        assert!(xdbf.strings(1).unwrap().is_none());
        // No string settings: English.
        assert_eq!(xdbf.default_language(), 1);
    }

    #[test]
    fn rejects_what_is_not_an_xdbf() {
        assert!(Xdbf::parse(b"XEX2....".to_vec()).is_err());
        let mut truncated = build(&[(namespace::METADATA, 1, vec![0; 16])]);
        truncated.truncate(truncated.len() - 1);
        assert!(Xdbf::parse(truncated).is_err());
    }
}
