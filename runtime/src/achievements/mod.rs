//! The title's achievements: what each one is, as the title defines them in
//! its XDBF ([`xdbf`]), read once the image is loaded, and which ones each
//! player has unlocked, kept in a database ([`db`]).

#[allow(
    dead_code,
    reason = "the achievement imports read and write it in the next steps"
)]
pub mod db;
pub mod xdbf;

use std::collections::HashMap;
use std::io;
use std::sync::OnceLock;

use crate::memory::GuestMemory;
use crate::xex::Xex;
use xdbf::{AchievementEntry, TITLE_NAME_STRING, Xdbf};

/// An achievement, with its text in the player's language.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Achievement {
    pub id: u16,
    /// The name, and what was done to earn it.
    pub label: String,
    pub description: String,
    /// What to do to earn it, shown before it is.
    pub unachieved: String,
    /// The icon's image ID in the XDBF.
    pub image_id: u32,
    pub gamerscore: u16,
    /// `XACHIEVEMENT_TYPE_*` in the low 3 bits, then
    /// `XACHIEVEMENT_DETAILS_SHOWUNACHIEVED` (0x8) and others.
    pub flags: u32,
}

/// A title and its achievements.
#[derive(Debug)]
pub struct Title {
    pub id: u32,
    pub name: String,
    pub achievements: Vec<Achievement>,
}

impl Title {
    pub fn gamerscore(&self) -> u32 {
        self.achievements
            .iter()
            .map(|a| u32::from(a.gamerscore))
            .sum()
    }

    /// The title, from its XDBF, with text in `language` (`XC_LANGUAGE_*`)
    /// or, where the title has none in it, in its default language.
    pub fn from_xdbf(id: u32, xdbf: &Xdbf, language: u32) -> io::Result<Title> {
        let strings = match xdbf.strings(language)? {
            Some(strings) => strings,
            None => xdbf.strings(xdbf.default_language())?.unwrap_or_default(),
        };
        let text = |id: u16| strings.get(&id).cloned().unwrap_or_default();
        let achievements = xdbf
            .achievements()?
            .into_iter()
            .map(|entry| achievement(entry, &strings))
            .collect();
        Ok(Title {
            id,
            name: text(TITLE_NAME_STRING),
            achievements,
        })
    }
}

fn achievement(entry: AchievementEntry, strings: &HashMap<u16, String>) -> Achievement {
    let text = |id: u16| strings.get(&id).cloned().unwrap_or_default();
    Achievement {
        id: entry.id,
        label: text(entry.label_id),
        description: text(entry.description_id),
        unachieved: text(entry.unachieved_id),
        image_id: entry.image_id,
        gamerscore: entry.gamerscore,
        flags: entry.flags,
    }
}

static TITLE: OnceLock<Title> = OnceLock::new();

/// Reads the title's achievements from its XDBF, in the loaded image, with
/// text in `language`. A title without one has no achievements.
pub fn load(memory: &GuestMemory, xex: &Xex, language: u32) -> io::Result<&'static Title> {
    let title = match xex.resource(&format!("{:08X}", xex.title_id)) {
        Some(resource) => {
            let mut data = vec![0; resource.size as usize];
            memory.read_bytes(resource.address, &mut data);
            let xdbf = Xdbf::parse(data)?;
            Title::from_xdbf(xex.title_id, &xdbf, language)?
        }
        None => Title {
            id: xex.title_id,
            name: String::new(),
            achievements: Vec::new(),
        },
    };
    TITLE
        .set(title)
        .map_err(|_| io::Error::other("the achievements have already been loaded"))?;
    Ok(get())
}

/// The title's achievements, once loaded.
pub fn get() -> &'static Title {
    TITLE.get().expect("the achievements have not been loaded")
}

#[cfg(test)]
mod tests {
    use super::xdbf::namespace;
    use super::xdbf::tests::{achievement, build, list, strings};
    use super::*;
    use std::path::Path;

    #[test]
    fn text_falls_back_to_the_default_language() {
        let xdbf = Xdbf::parse(build(&[
            (
                namespace::METADATA,
                0x5841_4348,
                list(b"XACH", 1, &achievement(1, [1, 2, 3], 40, 9)),
            ),
            (
                namespace::STRING_TABLE,
                1,
                strings(&[
                    (1, "First"),
                    (2, "Did it."),
                    (3, "Do it."),
                    (0x8000, "Game"),
                ]),
            ),
        ]))
        .unwrap();
        // No Italian (6): English, the default.
        let title = Title::from_xdbf(0x1234_5678, &xdbf, 6).unwrap();
        assert_eq!(title.name, "Game");
        assert_eq!(
            title.achievements,
            [Achievement {
                id: 1,
                label: "First".into(),
                description: "Did it.".into(),
                unachieved: "Do it.".into(),
                image_id: 0x11,
                gamerscore: 40,
                flags: 9,
            }]
        );
    }

    #[test]
    fn reads_the_games_achievements() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../extracted");
        let xex = Xex::read(&dir.join("default.xex"))
            .expect("extracted/default.xex: run the build script first");
        let resource = xex.resource("545107D1").unwrap();
        // The unpacked image is laid out as it is loaded.
        let pe = std::fs::read(dir.join("default.pe")).unwrap();
        let at = (resource.address - xex.image_base) as usize;
        let xdbf = Xdbf::parse(pe[at..at + resource.size as usize].to_vec()).unwrap();

        let title = Title::from_xdbf(xex.title_id, &xdbf, 1).unwrap();
        assert_eq!(title.name, "Saints Row");
        assert_eq!(title.achievements.len(), 43);
        assert_eq!(title.gamerscore(), 1000);
        let first = &title.achievements[0];
        assert_eq!(
            (first.id, first.label.as_str(), first.gamerscore),
            (1, "Colombian Made", 40)
        );
        assert_eq!(first.unachieved, "Take over Los Carnales territory.");

        let german = Title::from_xdbf(xex.title_id, &xdbf, 3).unwrap();
        assert_ne!(german.achievements[0].description, first.description);
    }
}
