//! The user's settings, kept in `config.yaml` in the data directory.
//!
//! The file is written with every setting's default the first time, and
//! rewritten on each start so settings added since show up in it; a setting
//! missing from it takes its default, so an older file still loads.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

/// The file's name, in the data directory.
const FILE_NAME: &str = "config.yaml";

#[derive(Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct SaintsRecompConfig {
    #[allow(dead_code, reason = "for the window, which is not made yet")]
    pub window_title: String,
    /// The console's language, which the game asks the system settings for.
    pub language: Language,
    /// The console's region, which the game asks XAM for. Japan and
    /// Australia/New Zealand get the censored version of some content (the
    /// strip-club dancers' models, for one); every other region plays the
    /// same.
    pub region: GameRegion,
}

impl Default for SaintsRecompConfig {
    fn default() -> Self {
        SaintsRecompConfig {
            window_title: "saints-recomp".into(),
            language: Language::English,
            region: GameRegion::NorthAmerica,
        }
    }
}

/// The console's languages, as the system settings number them
/// (`XC_LANGUAGE_*`). The game may not have text for all of them.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Language {
    English = 1,
    Japanese = 2,
    German = 3,
    French = 4,
    Spanish = 5,
    Italian = 6,
    Korean = 7,
    TraditionalChinese = 8,
    Portuguese = 9,
    SimplifiedChinese = 10,
    Polish = 11,
    Russian = 12,
}

/// The console's regions, as `XGetGameRegion` numbers them
/// (`XC_GAME_REGION_*`): the area in the high byte, the part of it in the low
/// byte. The game checks for Japan (0x0101) and Australia/New Zealand
/// (0x0201) by these values.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GameRegion {
    NorthAmerica = 0x00FF,
    Japan = 0x0101,
    China = 0x0102,
    /// Asia apart from Japan and China.
    Asia = 0x01FC,
    AustraliaNewZealand = 0x0201,
    /// Europe apart from Australia and New Zealand, which the console counts
    /// in the same area.
    Europe = 0x02FE,
}

static CONFIG: OnceLock<SaintsRecompConfig> = OnceLock::new();

/// The settings, once loaded.
pub fn get() -> &'static SaintsRecompConfig {
    CONFIG.get().expect("the config has not been loaded")
}

/// Loads the settings from `data_dir`, writing the file with the defaults if
/// there is none, and returns its path.
pub fn load(data_dir: &Path) -> io::Result<PathBuf> {
    let path = data_dir.join(FILE_NAME);
    let config = read(&path)?;
    CONFIG
        .set(config)
        .map_err(|_| io::Error::other("the config has already been loaded"))?;
    Ok(path)
}

/// Reads the file at `path`, then writes it back with every setting in it.
fn read(path: &Path) -> io::Result<SaintsRecompConfig> {
    let error = |err: confy::ConfyError| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{}: {err}", path.display()),
        )
    };
    let config: SaintsRecompConfig = confy::load_path(path).map_err(error)?;
    confy::store_path(path, &config).map_err(error)?;
    Ok(config)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_settings_take_their_defaults_and_are_written() {
        let dir = std::env::temp_dir().join(format!("saints-recomp-config-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE_NAME);

        // No file: one is written with the defaults.
        let _ = std::fs::remove_file(&path);
        let config = read(&path).unwrap();
        assert!(matches!(config.language, Language::English));
        assert!(
            std::fs::read_to_string(&path)
                .unwrap()
                .contains("language: english")
        );

        // An older file, without the language: it loads, and gains it.
        std::fs::write(&path, "window_title: mine\n").unwrap();
        let config = read(&path).unwrap();
        assert_eq!(config.window_title, "mine");
        assert!(matches!(config.language, Language::English));
        assert!(std::fs::read_to_string(&path).unwrap().contains("language"));

        // A choice is kept.
        std::fs::write(&path, "language: german\n").unwrap();
        assert!(matches!(read(&path).unwrap().language, Language::German));
        std::fs::write(&path, "region: australia_new_zealand\n").unwrap();
        assert!(matches!(
            read(&path).unwrap().region,
            GameRegion::AustraliaNewZealand
        ));

        std::fs::remove_dir_all(&dir).unwrap();
    }
}
