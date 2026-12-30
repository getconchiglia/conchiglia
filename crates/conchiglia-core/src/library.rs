//! Finds ROMs and the save files that belong to them.

use std::cmp::Reverse;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::gba;
use crate::nds::{Console, Language, RomInfo};
use crate::slots;
use crate::store::{Stats, modified};

const SAVE_EXTENSIONS: [&str; 2] = ["sav", "dsv"];

#[derive(Clone, Debug)]
pub struct SaveInfo {
    pub path: PathBuf,
    pub size: u64,
    /// Unix seconds.
    pub modified: u64,
}

#[derive(Clone, Debug)]
pub struct Game {
    pub path: PathBuf,
    pub size: u64,
    pub info: RomInfo,
    /// Newest of the save files.
    pub save: Option<SaveInfo>,
    /// See [`sidecars`].
    pub sidecars: Vec<PathBuf>,
    /// The key of its first save on the server. It begins with the console, since games of
    /// others have codes like these. `None` for a GBA game that was not recognized yet: see
    /// [`crate::keys`].
    pub shared_key: Option<String>,
}

impl Game {
    pub fn load(path: PathBuf) -> std::io::Result<Self> {
        let sidecars = sidecars(&path);
        let size = fs::metadata(&path)?.len();
        let info = match console_of(&path) {
            Some(Console::Gba) => gba::read(&path)?,
            _ => RomInfo::read(&path)?,
        };
        Ok(Self::new(path, size, info, sidecars))
    }

    pub fn new(path: PathBuf, size: u64, info: RomInfo, sidecars: Vec<PathBuf>) -> Self {
        let mut game = Self {
            save: newest_save(&sidecars),
            path,
            size,
            info,
            sidecars,
            shared_key: None,
        };
        if !game.is_gba() {
            game.shared_key = Some(format!("nds:{}", game.key()));
        }
        game
    }

    /// Looks for saves again, for instance after a play session.
    pub fn refresh_saves(&mut self) {
        self.set_sidecars(sidecars(&self.path));
    }

    /// The same where a program keeps the saves elsewhere.
    pub fn set_sidecars(&mut self, sidecars: Vec<PathBuf>) {
        self.save = newest_save(&sidecars);
        self.sidecars = sidecars;
    }

    pub fn is_gba(&self) -> bool {
        self.info.console == Console::Gba
    }

    /// Identifies the dump itself, so statistics survive a rename. Only on this device: for
    /// the saves on the server there is [`Game::shared_key`].
    ///
    /// GBA games go by the name of the file, as their saves do. Modified ones often have
    /// the header of the original, and reading more of each would be slow.
    pub fn key(&self) -> String {
        if self.is_gba() {
            gba_key(&self.path)
        } else if self.info.game_code.is_empty() {
            format!("{}-{:04X}", self.info.internal_name, self.info.header_crc)
        } else {
            format!("{}-{:04X}", self.info.game_code, self.info.header_crc)
        }
    }

    pub fn stem(&self) -> String {
        stem(&self.path)
    }

    pub fn title(&self, language: Language) -> String {
        self.info.title(language).unwrap_or_else(|| self.stem())
    }

    /// Newest evidence of play: a session we launched, or a write to the save.
    pub fn last_played(&self, stats: &Stats) -> Option<u64> {
        let session = stats.get(&self.key()).map(|s| s.last_played);
        let save = self.save.as_ref().map(|s| s.modified);
        session.max(save).filter(|t| *t > 0)
    }

    pub fn play_seconds(&self, stats: &Stats) -> u64 {
        stats.get(&self.key()).map_or(0, |s| s.seconds)
    }
}

/// The [`Game::key`] of a GBA game. It changes together with the name of the file.
pub fn gba_key(rom: &Path) -> String {
    format!("gba-{}", stem(rom))
}

/// Whether there is a DS game with the same name beside a GBA game. Then nobody can tell
/// whose the saves are.
pub fn has_twin(game: &Game) -> bool {
    game.is_gba() && game.path.with_extension("nds").exists()
}

/// The console a game is for, going by the name of its file.
pub fn console_of(rom: &Path) -> Option<Console> {
    if has_extension(rom, "nds") {
        Some(Console::Ds)
    } else if has_extension(rom, "gba") {
        Some(Console::Gba)
    } else {
        None
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SortMode {
    #[default]
    Title,
    Recent,
    MostPlayed,
}

/// Indices of the games matching `query`, in display order.
pub fn arrange(
    games: &[Game],
    stats: &Stats,
    sort: SortMode,
    language: Language,
    query: &str,
) -> Vec<usize> {
    let query = searchable(query.trim());
    let mut order: Vec<_> = games
        .iter()
        .enumerate()
        .map(|(i, game)| (i, game, searchable(&game.title(language))))
        .filter(|(_, game, title)| {
            query.is_empty()
                || title.contains(&query)
                || searchable(&game.stem()).contains(&query)
                || game.info.game_code.to_lowercase() == query
        })
        .map(|(i, game, title)| {
            let rank = match sort {
                SortMode::Title => 0,
                SortMode::Recent => game.last_played(stats).unwrap_or(0),
                SortMode::MostPlayed => game.play_seconds(stats),
            };
            (Reverse(rank), title, i)
        })
        .collect();
    order.sort();
    order.into_iter().map(|(_, _, i)| i).collect()
}

/// Whether every word of `query` appears in the title, file name or code.
pub fn matches(game: &Game, language: Language, query: &str) -> bool {
    let (title, stem) = (game.title(language), game.stem());
    let text = searchable(&format!("{title} {stem} {}", game.info.game_code));
    searchable(query)
        .split_whitespace()
        .all(|word| text.contains(word))
}

/// Lowercase without accents, so that "poke" finds "POKÉMON".
pub fn searchable(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .map(|c| match c {
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' => 'a',
            'ç' => 'c',
            'è' | 'é' | 'ê' | 'ë' => 'e',
            'ì' | 'í' | 'î' | 'ï' => 'i',
            'ñ' => 'n',
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' => 'o',
            'ù' | 'ú' | 'û' | 'ü' => 'u',
            c => c,
        })
        .collect()
}

/// The entries of one folder that matter to us, each sorted by name.
#[derive(Default)]
pub struct Listing {
    pub roms: Vec<PathBuf>,
    /// Those for the GBA.
    pub gba: Vec<PathBuf>,
    pub sidecars: Vec<PathBuf>,
    pub folders: Vec<PathBuf>,
}

impl Listing {
    pub fn read(dir: &Path) -> std::io::Result<Self> {
        let mut listing = Self::default();
        for entry in fs::read_dir(dir)?.flatten() {
            if entry.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            let path = entry.path();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                listing.folders.push(path);
            } else if has_extension(&path, "nds") {
                if kind.is_file() || path.is_file() {
                    listing.roms.push(path);
                }
            } else if has_extension(&path, "gba") {
                if kind.is_file() || path.is_file() {
                    listing.gba.push(path);
                }
            } else if is_sidecar(&path) && (kind.is_file() || path.is_file()) {
                listing.sidecars.push(path);
            }
        }
        listing.roms.sort();
        listing.gba.sort();
        listing.sidecars.sort();
        listing.folders.sort();
        Ok(listing)
    }
}

pub fn is_save(path: &Path) -> bool {
    SAVE_EXTENSIONS.iter().any(|e| has_extension(path, e))
}

fn is_sidecar(path: &Path) -> bool {
    slots::number(path).is_some()
        || path.extension().is_some_and(|e| {
            let e = e.to_string_lossy().to_lowercase();
            SAVE_EXTENSIONS.contains(&e.as_str())
                || ["ml", "ss"].iter().any(|states| {
                    e.strip_prefix(states)
                        .is_some_and(|n| n.len() == 1 && n.as_bytes()[0].is_ascii_digit())
                })
        })
}

/// Files that must be renamed together with the ROM: saves next to it or in
/// `saves/`, those of the other [`slots`], and the save states of melonDS and mGBA.
///
/// This lists the folder again. Use [`Game::sidecars`] when going through many
/// games.
pub fn sidecars(rom: &Path) -> Vec<PathBuf> {
    let Some(parent) = rom.parent() else {
        return Vec::new();
    };
    let wanted = stem(rom);
    [parent.to_owned(), parent.join("saves")]
        .iter()
        .flat_map(|dir| Listing::read(dir).unwrap_or_default().sidecars)
        .filter(|path| stem(path) == wanted)
        .collect()
}

fn newest_save(sidecars: &[PathBuf]) -> Option<SaveInfo> {
    sidecars
        .iter()
        .filter(|p| is_save(p))
        .filter_map(|path| {
            Some(SaveInfo {
                size: fs::metadata(path).ok()?.len(),
                modified: modified(path),
                path: path.clone(),
            })
        })
        .max_by_key(|s| s.modified)
}

pub fn unix_seconds(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

pub fn stem(path: &Path) -> String {
    path.file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

fn has_extension(path: &Path, extension: &str) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case(extension))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn play_time_follows_a_gba_game() {
        let mut stats = Stats::default();
        let (old, new) = (
            gba_key(Path::new("a/Old.gba")),
            gba_key(Path::new("New.gba")),
        );
        stats.record(&old, 100, std::time::Duration::from_secs(60));
        stats.record(&new, 50, std::time::Duration::from_secs(5));
        stats.follow(&old, &new);
        stats.follow(&new, &new);
        assert_eq!(stats.get(&old), None);
        let entry = stats.get(&new).unwrap();
        let found = (entry.seconds, entry.sessions, entry.last_played);
        assert_eq!(found, (65, 2, 100));
    }
    use crate::nds::synthetic_rom;
    use std::time::Duration;

    fn rom(dir: &Path, file: &str, code: &str, title: &str) -> Game {
        let path = dir.join(file);
        fs::write(&path, synthetic_rom("T", code, title, 0)).unwrap();
        Game::load(path).unwrap()
    }

    #[test]
    fn matches_saves_by_exact_stem() {
        let dir = tempfile::tempdir().unwrap();
        let game = dir.path().join("Game v1.0.nds");
        fs::create_dir(dir.path().join("saves")).unwrap();
        for file in [
            "Game v1.0.sav",
            "Game v1.0.ml1",
            "Game v1.sav",
            "Game v1.0.txt",
            "saves/Game v1.0.sav",
            "saves/Game v1.0.sav3",
            "saves/Game v1.0.sav3.bak",
        ] {
            fs::write(dir.path().join(file), "1").unwrap();
        }
        assert_eq!(sidecars(&game).len(), 4);
        assert!(newest_save(&sidecars(&game)).is_some());
    }

    #[test]
    fn sorts_and_filters() {
        let dir = tempfile::tempdir().unwrap();
        let mut games = vec![
            rom(dir.path(), "1.nds", "AAAE", "beta"),
            rom(dir.path(), "2.nds", "BBBE", "Alpha"),
            rom(dir.path(), "3.nds", "CCCE", "Gammé"),
        ];
        games[2].save = Some(SaveInfo {
            path: PathBuf::new(),
            size: 1,
            modified: 500,
        });
        let mut stats = Stats::default();
        stats.record(&games[0].key(), 100, Duration::from_secs(60));

        let sorted = |sort, q| arrange(&games, &stats, sort, Language::English, q);
        assert_eq!(sorted(SortMode::Title, ""), [1, 0, 2]);
        assert_eq!(sorted(SortMode::Recent, ""), [2, 0, 1]);
        assert_eq!(sorted(SortMode::MostPlayed, ""), [0, 1, 2]);
        assert_eq!(sorted(SortMode::Title, "gamme"), [2]);
        assert_eq!(sorted(SortMode::Title, "bbbe"), [1]);

        let finds = |q| matches(&games[2], Language::English, q);
        assert!(finds("") && finds("3 GAMME") && finds("ccce") && !finds("gamme x"));
    }
}
