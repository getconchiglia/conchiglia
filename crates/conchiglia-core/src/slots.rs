//! The save slots of a game, so that it can be played more than once.
//!
//! The first one is the usual save. The others are in the folder `saves` beside the
//! game, as `game.sav1` to `game.sav9`. Every device calls them the same, so that they
//! can be shared: see [`crate::cloud`].

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::cloud;
use crate::cloud::sync::{Item, State};
use crate::library::Game;
use crate::nds::Language;
use crate::saves::Format;
use crate::store::{Stats, free_backup, modified};

pub const SLOTS: u8 = 10;
/// Characters in the name of a slot. The server allows some more.
pub const MAX_NAME: usize = 24;

/// Where the save of a slot is, or `None` for the first one: that is where the program
/// that runs the game wants it.
pub fn file(rom: &Path, slot: u8) -> Option<PathBuf> {
    let file = rom.with_extension(format!("sav{slot}"));
    let name = file.file_name().filter(|_| (1..SLOTS).contains(&slot))?;
    Some(rom.with_file_name("saves").join(name))
}

/// Where a program looks for the save of a game, and how it writes it.
#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    /// The save of the first slot is there, or will be.
    pub first: PathBuf,
    pub format: Format,
}

impl Place {
    /// Where the save of a slot is, or will be.
    pub fn file(&self, rom: &Path, slot: u8) -> PathBuf {
        // Those that others cannot read are not beside the game, where others look for them.
        let base = match self.format {
            Format::Hardware => &self.first,
            _ => rom,
        };
        file(base, slot).unwrap_or_else(|| self.first.clone())
    }
}

/// The slot that a file belongs to, if it is not the first one.
pub fn number(path: &Path) -> Option<u8> {
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    let number = extension.strip_prefix("sav")?.parse().ok()?;
    let is_plain = extension.len() == 4;
    (is_plain && (1..SLOTS).contains(&number)).then_some(number)
}

/// Adds a slot to the key of a game. The first one has the plain key.
pub fn key(game: &str, slot: u8) -> String {
    if slot == 0 {
        game.to_owned()
    } else {
        format!("{game}.{slot}")
    }
}

/// What the user calls the slots, by their key on the server.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Names(BTreeMap<String, Name>);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Name {
    /// Empty if it was taken away, and the server does not know yet.
    text: String,
    /// The server does not know it yet.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    new: bool,
}

impl Names {
    pub fn get(&self, key: &str) -> Option<&str> {
        let name = self.0.get(key).map(|n| &*n.text);
        name.filter(|n| !n.is_empty())
    }

    /// Nothing but spaces takes the name away.
    pub fn set(&mut self, key: &str, name: &str) {
        let text = name.trim().chars().filter(|c| !c.is_control());
        let text: String = text.take(MAX_NAME).collect();
        if self.get(key).unwrap_or_default() != text {
            self.0.insert(key.to_owned(), Name { text, new: true });
        }
    }

    /// Those that the server does not know yet.
    pub(crate) fn news(&self) -> impl Iterator<Item = (&str, &str)> {
        let news = self.0.iter().filter(|(_, name)| name.new);
        news.map(|(key, name)| (&**key, &*name.text))
    }

    /// The server has `name` from now on, or none if it is empty.
    pub(crate) fn settle(&mut self, key: &str, name: &str) {
        if name.is_empty() {
            self.0.remove(key);
        } else {
            let text = name.to_owned();
            self.0.insert(key.to_owned(), Name { text, new: false });
        }
    }

    pub(crate) fn is_new(&self, key: &str) -> bool {
        self.0.get(key).is_some_and(|n| n.new)
    }
}

/// A save slot, for the user to choose.
#[derive(Clone, Debug, PartialEq)]
pub struct Slot {
    pub number: u8,
    /// On the server, and in [`Names`].
    pub key: String,
    pub name: Option<String>,
    pub path: PathBuf,
    /// When the progress in it was made here, in Unix seconds. `None` if there is none.
    pub here: Option<u64>,
    /// When the progress was made that is on the server, as far as we know.
    pub there: Option<u64>,
    /// Both are the same, and nothing has been played since.
    pub is_shared: bool,
}

impl Slot {
    /// Whether there is any progress in it, here or on the server.
    pub fn is_used(&self) -> bool {
        self.here.is_some() || self.there.is_some()
    }
}

/// What it takes to know the slots of a game.
#[derive(Clone, Copy)]
pub struct Slots<'a> {
    pub names: &'a Names,
    pub state: &'a State,
    pub stats: &'a Stats,
}

impl Slots<'_> {
    /// The slots of a game that exist: the first one, the one in use, and all that have
    /// a file, a name, or progress on the server.
    fn numbers(&self, game: &Game, shared: &str, chosen: u8) -> BTreeSet<u8> {
        let mut numbers = BTreeSet::from([0, chosen.min(SLOTS - 1)]);
        numbers.extend(game.sidecars.iter().filter_map(|path| number(path)));
        numbers.extend((1..SLOTS).filter(|slot| {
            let key = key(shared, *slot);
            self.names.get(&key).is_some() || self.state.remote(&key).is_some()
        }));
        numbers
    }

    fn item(&self, game: &Game, shared: &str, place: &Place, slot: u8) -> Item {
        let played = self.stats.get(&slot_key(game, slot));
        Item {
            key: key(shared, slot),
            title: game.title(Language::English),
            path: place.file(&game.path, slot),
            played: played.map(|s| s.last_played),
            format: place.format,
        }
    }

    /// None for a game that was not recognized yet, see [`Game::shared_key`].
    pub fn list(&self, game: &Game, place: &Place, chosen: u8) -> Vec<Slot> {
        let Some(shared) = &game.shared_key else {
            return Vec::new();
        };
        let slot = |number| {
            let item = self.item(game, shared, place, number);
            let there = self.state.date(&item.key);
            let is_shared = there.is_some() && self.state.is_settled(&item);
            // Some programs do not change the date of the save, and that of one that was
            // received may be wrong.
            let here = || {
                let date = progress(&item.path, item.format);
                date.map(|date| date.max(item.played.unwrap_or(0)))
            };
            Slot {
                name: self.names.get(&item.key).map(str::to_owned),
                here: if is_shared { there } else { here() },
                there,
                is_shared,
                path: item.path,
                number,
                key: item.key,
            }
        };
        let numbers = self.numbers(game, shared, chosen);
        numbers.into_iter().map(slot).collect()
    }

    /// The saves to share, of every slot. None for a game that was not recognized yet.
    pub fn items(&self, game: &Game, place: &Place, chosen: u8) -> Vec<Item> {
        let Some(shared) = &game.shared_key else {
            return Vec::new();
        };
        let mut numbers = self.numbers(game, shared, chosen);
        // The server still has to hear about those.
        numbers.extend((0..SLOTS).filter(|slot| self.state.is_deleted(&key(shared, *slot))));
        let old = played_before(self.stats, game);
        let item = |slot| {
            let mut item = self.item(game, shared, place, slot);
            item.played = item.played.or(old);
            item
        };
        numbers.into_iter().map(item).collect()
    }
}

/// Whether to ask which one to play: there is more than one that means something.
pub fn is_choice(slots: &[Slot], chosen: u8) -> bool {
    let matter = |s: &&Slot| s.is_used() || s.name.is_some() || s.number == chosen;
    slots.iter().filter(matter).count() > 1
}

/// Remembers that a slot of a game was played.
pub fn record(stats: &mut Stats, game: &Game, slot: u8, ended: u64, length: Duration) {
    if let Some(old) = played_before(stats, game) {
        let slots = game.sidecars.iter().filter_map(|path| number(path));
        for slot in BTreeSet::from_iter(slots.chain([0])) {
            stats.record(&slot_key(game, slot), old, Duration::ZERO);
        }
    }
    stats.record(&game.key(), ended, length);
    stats.record(&slot_key(game, slot), ended, length);
}

/// When a game was last played, if that was before slots were told apart. It may have
/// been any of them.
fn played_before(stats: &Stats, game: &Game) -> Option<u64> {
    let mut slots = (0..SLOTS).map(|slot| stats.get(&slot_key(game, slot)));
    let is_old = slots.all(|played| played.is_none());
    let played = stats.get(&game.key()).filter(|_| is_old);
    played.map(|p| p.last_played)
}

/// The key of a slot in [`Stats`]. The first one has a number too, since the plain key
/// is that of the game.
fn slot_key(game: &Game, slot: u8) -> String {
    format!("{}.{slot}", game.key())
}

/// The first slot that nothing is known about.
pub fn free(slots: &[Slot]) -> Option<u8> {
    (0..SLOTS).find(|number| slots.iter().all(|s| s.number != *number))
}

/// Empties a slot, here and, the next time the saves are shared, on the other devices.
/// The save stays beside it as `.bak`. Returns where, if there was any progress.
pub fn delete(slot: &Slot, names: &mut Names, state: &mut State) -> io::Result<Option<PathBuf>> {
    let backup = remove(&slot.path)?;
    names.settle(&slot.key, "");
    state.delete(&slot.key);
    Ok(backup)
}

/// Puts a save aside. One without any progress is not worth keeping.
pub(crate) fn remove(save: &Path) -> io::Result<Option<PathBuf>> {
    if !save.try_exists()? {
        return Ok(None);
    }
    if progress(save, Format::Plain).is_none() {
        return fs::remove_file(save).map(|()| None);
    }
    let backup = free_backup(save)?;
    fs::rename(save, &backup)?;
    Ok(Some(backup))
}

/// The date of a save, unless it is missing or empty.
fn progress(save: &Path, format: Format) -> Option<u64> {
    let file = File::open(save).ok()?;
    let len = file.metadata().ok()?.len();
    let mut file = file.take(format.memory_len(len));
    let mut piece = vec![0; 32 * 1024];
    // Nearly always decided by the first piece.
    loop {
        let len = file.read(&mut piece).ok()?;
        if len == 0 {
            return None;
        }
        if !cloud::is_blank(&piece[..len]) {
            break;
        }
    }
    Some(modified(save))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gba;
    use crate::nds::synthetic_rom;

    fn plain(first: &Path) -> Place {
        Place {
            first: first.to_owned(),
            format: Format::Plain,
        }
    }

    #[test]
    fn gba_games_have_slots_once_they_are_recognized() {
        let folder = tempfile::tempdir().unwrap();
        let path = |name: &str| folder.path().join(name);
        fs::write(path("a.gba"), gba::synthetic_rom("T", "ABCE")).unwrap();
        fs::create_dir_all(path("program/saves")).unwrap();
        // Nothing but the clock in it.
        let blank = [&[0xFF; 512][..], &[1; 16]].concat();
        fs::write(path("program/a.sav"), blank).unwrap();
        fs::write(path("program/saves/a.sav2"), [1; 512]).unwrap();
        let mut game = Game::load(path("a.gba")).unwrap();
        let place = Place {
            first: path("program/a.sav"),
            format: Format::Hardware,
        };
        game.set_sidecars(crate::library::sidecars(&place.first));
        let known = Slots {
            names: &Names::default(),
            state: &State::default(),
            stats: &Stats::default(),
        };
        assert!(
            known.list(&game, &place, 0).is_empty() && known.items(&game, &place, 0).is_empty()
        );
        game.shared_key = Some("gba:ABCE-12345678".into());
        let slots = known.list(&game, &place, 0);
        let seen: Vec<_> = slots.iter().map(|s| (&*s.key, s.is_used())).collect();
        let wanted = [("gba:ABCE-12345678", false), ("gba:ABCE-12345678.2", true)];
        assert_eq!(seen, wanted);
        assert_eq!(slots[1].path, path("program/saves/a.sav2"));
        // Others read those beside the game.
        let place = Place {
            format: Format::Emulator,
            ..place
        };
        assert_eq!(known.list(&game, &place, 0)[1].path, path("saves/a.sav2"));
    }

    #[test]
    fn slots_have_their_own_files() {
        let rom = Path::new("roms/Città.v1.nds");
        assert_eq!(file(rom, 0), None);
        assert_eq!(file(rom, 10), None);
        let second = file(rom, 2).unwrap();
        assert_eq!(second, Path::new("roms/saves/Città.v1.sav2"));
        assert_eq!(number(&second), Some(2));
        for other in [
            "a.sav", "a.sav0", "a.sav12", "a.sav+1", "a.dsv", "a.ml1", "sav1",
        ] {
            assert_eq!(number(Path::new(other)), None, "{other}");
        }
        assert_eq!(
            (key("nds:A", 0), key("nds:A", 3)),
            ("nds:A".into(), "nds:A.3".into())
        );
    }

    #[test]
    fn finds_the_slots_of_a_game() {
        let folder = tempfile::tempdir().unwrap();
        let rom = folder.path().join("a.nds");
        fs::write(&rom, synthetic_rom("T", "AMCE", "A", 0)).unwrap();
        fs::create_dir(folder.path().join("saves")).unwrap();
        let first = rom.with_extension("sav");
        fs::write(&first, "x").unwrap();
        fs::write(file(&rom, 2).unwrap(), "y").unwrap();
        fs::write(file(&rom, 4).unwrap(), [0xFF; 100_000]).unwrap();
        let game = Game::load(rom.clone()).unwrap();
        let shared = game.shared_key.clone().unwrap();

        let (mut names, mut state) = (Names::default(), State::default());
        let mut stats = Stats::default();
        names.set(&key(&shared, 5), " A\nnew one ");
        let future = 1 << 40;
        stats.record(&slot_key(&game, 2), future, Duration::ZERO);
        let known = Slots {
            names: &names,
            state: &state,
            stats: &stats,
        };
        let place = plain(&first);
        let slots = known.list(&game, &place, 7);
        let seen: Vec<_> = slots.iter().map(|s| (s.number, s.is_used())).collect();
        assert_eq!(
            seen,
            [(0, true), (2, true), (4, false), (5, false), (7, false)]
        );
        assert_eq!(slots[1].here, Some(future));
        assert_eq!(slots[3].name.as_deref(), Some("Anew one"));
        assert_eq!(free(&slots), Some(1));
        let items = known.items(&game, &place, 0);
        assert_eq!(items.len(), 4);
        assert_eq!((&items[0].path, items[0].played), (&first, None));
        assert_eq!(items[1].played, Some(future));
        assert!(is_choice(&slots, 0) && is_choice(&slots[..1], 0) == is_choice(&[], 0));
        // A new one, that was chosen but not played yet.
        assert!(is_choice(&[slots[0].clone(), slots[4].clone()], 7));
        assert!(!is_choice(&[slots[0].clone(), slots[4].clone()], 0));

        // Nothing is lost, and an empty one is not kept.
        let kept = delete(&slots[1], &mut names, &mut state).unwrap().unwrap();
        assert_eq!(kept, folder.path().join("saves/a.sav2.bak"));
        assert_eq!(fs::read(kept).unwrap(), b"y");
        assert_eq!(delete(&slots[2], &mut names, &mut state).unwrap(), None);
        delete(&slots[3], &mut names, &mut state).unwrap();
        assert_eq!(names.get(&slots[3].key), None);
        let game = Game::load(rom).unwrap();
        assert_eq!(game.sidecars, [first]);
    }

    #[test]
    fn remembers_which_slot_was_played() {
        let folder = tempfile::tempdir().unwrap();
        let rom = folder.path().join("a.nds");
        fs::write(&rom, synthetic_rom("T", "AMCE", "A", 0)).unwrap();
        fs::create_dir(folder.path().join("saves")).unwrap();
        fs::write(file(&rom, 3).unwrap(), "x").unwrap();
        let game = Game::load(rom.clone()).unwrap();
        let place = plain(&rom.with_extension("sav"));
        let (names, state) = (Names::default(), State::default());
        let played = |stats: &Stats| -> Vec<_> {
            let known = Slots {
                names: &names,
                state: &state,
                stats,
            };
            let items = known.items(&game, &place, 5);
            items.into_iter().map(|i| i.played).collect()
        };
        let mut stats = Stats::default();
        assert_eq!(played(&stats), [None; 3]);
        // It may have been any of them.
        stats.record(&game.key(), 10, Duration::ZERO);
        assert_eq!(played(&stats), [Some(10); 3]);
        record(&mut stats, &game, 3, 20, Duration::from_secs(5));
        record(&mut stats, &game, 3, 30, Duration::from_secs(5));
        assert_eq!(played(&stats), [Some(10), Some(30), None]);
        let all = stats.get(&game.key()).unwrap();
        assert_eq!((all.last_played, all.seconds), (30, 10));
    }

    #[test]
    fn remembers_which_names_are_new() {
        let mut names = Names::default();
        names.settle("a", "One");
        names.set("a", "One");
        assert_eq!(names.news().count(), 0);
        names.set("a", " ");
        names.set("b", &"è".repeat(100));
        assert_eq!(names.get("a"), None);
        let news: Vec<_> = names.news().map(|(k, n)| (k, n.chars().count())).collect();
        assert_eq!(news, [("a", 0), ("b", MAX_NAME)]);
        names.settle("a", "");
        assert!(!names.is_new("a") && names.is_new("b"));
        let text = serde_json::to_string(&names).unwrap();
        assert_eq!(serde_json::from_str::<Names>(&text).unwrap(), names);
    }
}
