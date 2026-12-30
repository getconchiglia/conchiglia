//! Recognizes GBA games, to find their saves on the server.
//!
//! Each of them has to be read whole, see [`gba::key`], so this is done only once, and only
//! for the games that need it. It takes long enough for the user to wonder: [`Reading`]
//! tells how it is going.

use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use crate::cloud::sync::State;
use crate::gba;
use crate::index::{Index, Stamp};
use crate::library::{Game, is_save};
use crate::rename::Move;
use crate::slots;

/// Before that, it is too early to say how long it takes.
const FIRST_GUESS: Duration = Duration::from_millis(400);

/// The keys of the games already read. Several threads may use it.
pub struct Keys(Mutex<Index<String>>);

/// How far the games have been read.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Reading {
    /// The one that is read now, from 1 on, and how many there are.
    pub game: usize,
    pub games: usize,
    /// In bytes, for all of them.
    pub done: u64,
    pub total: u64,
    /// `None` as long as nobody can tell.
    pub left: Option<Duration>,
}

impl Reading {
    pub fn fraction(&self) -> f32 {
        self.done as f32 / self.total.max(1) as f32
    }
}

/// Why some games still have no key.
#[derive(Debug, Default)]
pub struct Unread {
    /// `progress` asked to stop.
    pub stopped: bool,
    pub failed: Vec<(PathBuf, io::Error)>,
}

/// Whether sharing the saves of a game takes its key, and that is not known: there are saves
/// here, or there may be some on the server.
pub fn is_needed(game: &Game, state: &State) -> bool {
    let is_save = |path: &PathBuf| is_save(path) || slots::number(path).is_some();
    game.shared_key.is_none() && (game.sidecars.iter().any(is_save) || state.may_have(game))
}

impl Keys {
    pub fn load(file: PathBuf) -> Self {
        Self(Mutex::new(Index::load(file)))
    }

    fn index(&self) -> MutexGuard<'_, Index<String>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The key of a game that was read before and has not changed since.
    pub fn known(&self, rom: &Path) -> Option<String> {
        // Modified games often are as long as the original.
        let stamp = Stamp::dated(rom).ok()?;
        self.index().get(rom, stamp)
    }

    /// Keeps the keys of renamed games.
    pub fn follow(&self, moves: &[Move]) {
        self.index().follow(moves);
    }

    /// Gives their keys to the games that have none, and reads those it does not know.
    /// `progress` gets how far it is, and in which of them. It returns whether to go on. What
    /// was read until then is remembered.
    pub fn recognize<'a>(
        &self,
        games: impl IntoIterator<Item = &'a mut Game>,
        mut progress: impl FnMut(&Reading, &Game) -> bool,
    ) -> Unread {
        let mut unknown = Vec::new();
        for game in games {
            if game.shared_key.is_none() {
                game.shared_key = self.known(&game.path);
            }
            if game.shared_key.is_none() {
                unknown.push(game);
            }
        }
        let mut unread = Unread::default();
        let mut reading = Reading {
            games: unknown.len(),
            total: unknown.iter().map(|g| g.size).sum(),
            ..Default::default()
        };
        let started = Instant::now();
        let mut before = 0;
        for game in unknown {
            reading.game += 1;
            reading.done = before;
            before += game.size;
            // Another thread may have been faster.
            game.shared_key = self.known(&game.path);
            if game.shared_key.is_some() {
                continue;
            }
            let key = self.read(&game.path, |len| {
                reading.done += len as u64;
                reading.left = left(started.elapsed(), reading.done, reading.total);
                progress(&reading, game)
            });
            match key {
                Ok(Some(key)) => game.shared_key = Some(key),
                Ok(None) => {
                    unread.stopped = true;
                    break;
                }
                Err(error) => {
                    log::warn!("cannot read {}: {error}", game.path.display());
                    unread.failed.push((game.path.clone(), error));
                }
            }
        }
        unread
    }

    fn read(&self, rom: &Path, go_on: impl FnMut(usize) -> bool) -> io::Result<Option<String>> {
        let stamp = Stamp::dated(rom)?;
        let started = Instant::now();
        let Some(key) = gba::key(File::open(rom)?, go_on)? else {
            return Ok(None);
        };
        if Stamp::dated(rom)? != stamp {
            return Err(io::Error::other("the file has changed meanwhile"));
        }
        log::debug!("{} is {key}, in {:.0?}", rom.display(), started.elapsed());
        self.index().insert(rom.to_owned(), stamp, key.clone());
        Ok(Some(key))
    }
}

fn left(elapsed: Duration, done: u64, total: u64) -> Option<Duration> {
    let rest = total.saturating_sub(done) as f64 / done.max(1) as f64;
    (elapsed >= FIRST_GUESS && done > 0).then(|| elapsed.mul_f64(rest))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn game(folder: &Path, name: &str, code: &str, len: usize) -> Game {
        let path = folder.join(name);
        let mut rom = gba::synthetic_rom("T", code);
        rom.resize(len, 7);
        fs::write(&path, rom).unwrap();
        let info = gba::read(&path).unwrap();
        Game::new(path, len as u64, info, Vec::new())
    }

    #[test]
    fn reads_each_game_only_once() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("keys.jsonl");
        let new = |name, code| game(folder.path(), name, code, 700_000);
        let mut games = [new("a.gba", "ABCE"), new("b.gba", "")];
        let keys = Keys::load(file.clone());
        let mut seen = Vec::new();
        let unread = keys.recognize(&mut games, |reading, _| {
            seen.push((reading.game, reading.games, reading.done));
            true
        });
        assert!(!unread.stopped && unread.failed.is_empty());
        let (piece, len) = (512 * 1024, 700_000);
        let steps = [(1, piece), (1, len), (2, len + piece), (2, 2 * len)];
        assert_eq!(seen, steps.map(|(game, done)| (game, 2, done)));
        let found: Vec<_> = games
            .iter()
            .map(|g| g.shared_key.clone().unwrap())
            .collect();
        assert!(found[0].starts_with("gba:ABCE-") && !found[1].contains('-'));

        // Also after a restart, and with another name.
        let from = games[0].path.clone();
        let to = folder.path().join("c.gba");
        fs::rename(&from, &to).unwrap();
        let keys = Keys::load(file);
        keys.follow(&[Move {
            from,
            to: to.clone(),
        }]);
        let mut again = [Game::load(to.clone()).unwrap(), new("b.gba", "")];
        assert_eq!(again[0].shared_key, None);
        assert_eq!(keys.known(&to), Some(found[0].clone()));
        // It was written again just now.
        let mut read = 0;
        keys.recognize(&mut again, |reading, _| {
            assert_eq!(reading.games, 1);
            read += 1;
            true
        });
        assert!(read <= 2);
        assert_eq!(again[1].shared_key, Some(found[1].clone()));

        // One that was replaced is another game, even if it is as long.
        let mut rom = fs::read(&to).unwrap();
        rom[1000] ^= 1;
        fs::write(&to, rom).unwrap();
        assert_eq!(keys.known(&to), None);
    }

    #[test]
    fn goes_on_where_it_was_stopped() {
        let folder = tempfile::tempdir().unwrap();
        let mut games = ["a.gba", "b.gba", "c.gba"].map(|n| game(folder.path(), n, "ABCE", 300));
        fs::remove_file(&games[0].path).unwrap();
        let keys = Keys::load(folder.path().join("keys.jsonl"));
        let unread = keys.recognize(&mut games, |reading, _| reading.game < 3);
        assert!(unread.stopped);
        assert_eq!(unread.failed[0].0, games[0].path);
        let has_key = games.each_ref().map(|g| g.shared_key.is_some());
        assert_eq!(has_key, [false, true, false]);
        let unread = keys.recognize(&mut games[1..], |reading, game| {
            assert!(game.path.ends_with("c.gba"));
            assert_eq!((reading.games, reading.fraction()), (1, 1.0));
            true
        });
        assert!(!unread.stopped && games[2].shared_key.is_some());
    }

    #[test]
    fn tells_how_long_it_takes() {
        let second = Duration::from_secs(1);
        assert_eq!(left(second, 0, 100), None);
        assert_eq!(left(second / 10, 50, 100), None);
        assert_eq!(left(second, 25, 100), Some(second * 3));
        assert_eq!(left(second, 100, 100), Some(Duration::ZERO));
        // Something was larger than expected.
        assert_eq!(left(second, 200, 100), Some(Duration::ZERO));
    }
}
