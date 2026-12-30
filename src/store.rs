//! Settings, and where they are stored.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub use conchiglia_core::store::*;

use crate::cloud::Account;
use crate::library::SortMode;
use crate::nds::{Console, Language};

/// Where Conchiglia keeps its files. `CONCHIGLIA_DATA_DIR` overrides it, which is
/// handy for portable installs and tests.
pub fn data_dir() -> PathBuf {
    std::env::var_os("CONCHIGLIA_DATA_DIR")
        .map(PathBuf::from)
        .or_else(|| dirs::data_dir().map(|d| adopt(&d)))
        .unwrap_or_else(|| PathBuf::from(".conchiglia"))
}

/// Our folder among those of other programs. It takes over the one from when
/// Conchiglia was called RomMan.
fn adopt(parent: &Path) -> PathBuf {
    let (folder, old) = (parent.join("conchiglia"), parent.join("romman"));
    if !folder.exists() && old.is_dir() && std::fs::rename(&old, &folder).is_err() {
        return old;
    }
    folder
}

/// What was chosen for the games of one console.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Place {
    pub last_folder: Option<PathBuf>,
    /// Newest first.
    pub recent: Vec<PathBuf>,
    /// `None` means auto-detect.
    pub emulator: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// The console whose games are shown.
    pub console: Console,
    /// Not nested in the file, where it was before there were GBA games.
    #[serde(flatten)]
    ds: Place,
    gba: Place,
    pub template: String,
    pub language: Language,
    pub sort: SortMode,
    pub download_covers: bool,
    /// Get new versions of the program as soon as they are out.
    pub updates: bool,
    /// Also list ROMs that are not games.
    pub show_homebrew: bool,
    pub sounds: bool,
    /// From 0 to 1.
    pub volume: f32,
    /// Swap confirm and back on controllers.
    pub swap_buttons: bool,
    /// Where the saves are shared with other devices.
    pub cloud: Account,
    /// The save slot each game is played with, unless it is the first one.
    pub slots: BTreeMap<String, u8>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            console: Console::default(),
            ds: Place::default(),
            gba: Place::default(),
            template: crate::rename::DEFAULT_TEMPLATE.to_owned(),
            language: Language::default(),
            sort: SortMode::default(),
            download_covers: true,
            updates: true,
            show_homebrew: false,
            sounds: true,
            volume: 0.7,
            swap_buttons: false,
            cloud: Account::default(),
            slots: BTreeMap::new(),
        }
    }
}

impl Config {
    pub fn place(&self, console: Console) -> &Place {
        match console {
            Console::Ds => &self.ds,
            Console::Gba => &self.gba,
        }
    }

    pub fn place_mut(&mut self, console: Console) -> &mut Place {
        match console {
            Console::Ds => &mut self.ds,
            Console::Gba => &mut self.gba,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn takes_over_the_old_folder_once() {
        let dir = tempfile::tempdir().unwrap();
        let (new, old) = (dir.path().join("conchiglia"), dir.path().join("romman"));
        assert_eq!(adopt(dir.path()), new);
        assert!(!new.exists());
        fs::create_dir(&old).unwrap();
        fs::write(old.join("stats.json"), "1").unwrap();
        assert_eq!(adopt(dir.path()), new);
        assert!(new.join("stats.json").exists() && !old.exists());
        // One that comes back later is left alone.
        fs::create_dir(&old).unwrap();
        assert_eq!(adopt(dir.path()), new);
        assert!(new.join("stats.json").exists() && old.exists());
    }

    #[test]
    fn round_trips_and_tolerates_old_or_broken_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub/config.json");
        let config = Config {
            language: Language::Italian,
            ..Default::default()
        };
        save(&path, &config).unwrap();
        assert_eq!(load::<Config>(&path), config);

        fs::write(&path, r#"{"sort":"Recent"}"#).unwrap();
        assert_eq!(load::<Config>(&path).sort, SortMode::Recent);
        assert!(load::<Config>(&path).download_covers);

        // As it was before there were GBA games.
        fs::write(
            &path,
            r#"{"last_folder":"/ds","emulator":"/e","sounds":false}"#,
        )
        .unwrap();
        let mut config: Config = load(&path);
        let ds = config.place(Console::Ds).clone();
        assert_eq!(ds.last_folder.as_deref(), Some(Path::new("/ds")));
        assert_eq!(ds.emulator.as_deref(), Some(Path::new("/e")));
        assert_eq!(config.place(Console::Gba), &Place::default());
        assert!(config.console == Console::Ds && !config.sounds);

        config.place_mut(Console::Gba).last_folder = Some("/gba".into());
        config.console = Console::Gba;
        save(&path, &config).unwrap();
        let again: Config = load(&path);
        assert_eq!((&again, again.place(Console::Ds)), (&config, &ds));

        fs::write(&path, "{oops").unwrap();
        assert_eq!(load::<Config>(&path), Config::default());
        assert!(path.with_extension("json.bak").exists());
    }
}
