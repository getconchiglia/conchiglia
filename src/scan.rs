//! Background scan of a folder that reports every game as soon as it is read.
//!
//! One thread walks the folders and others read the ROMs, so the total is
//! known early and games start to appear right away. Files that are only in
//! iCloud have their own thread, so they do not hold up those on the disk. Each folder is listed
//! only once, however many games it holds, and files that did not change since
//! an earlier scan are not opened at all.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use crate::index::{Index, Stamp, is_in_cloud};
use crate::library::{self, Game, Listing};
use crate::nds::{Console, Health, RomInfo};
use conchiglia_core::gba;

/// Keeps `conchiglia ~` from crawling an entire disk.
const MAX_DEPTH: usize = 6;

pub enum Event {
    /// A folder was listed and holds this many ROMs.
    Folder {
        roms: usize,
    },
    /// About to open a file that the system has to download first.
    Downloading,
    Game(Box<Game>),
    /// Homebrew that was left out.
    Hidden,
    Unreadable,
    /// A save whose name matches no game.
    Spare(PathBuf),
    /// Always the last event.
    Finished(io::Result<()>),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Progress {
    pub folders: usize,
    /// ROM files detected so far.
    pub found: usize,
    pub loaded: usize,
    pub saves: usize,
    /// Dumps that failed the quick check.
    pub flagged: usize,
    pub unreadable: usize,
    /// Homebrew that was left out. The other numbers do not include it.
    pub hidden: usize,
    /// Some files have to be downloaded before they can be read.
    pub cloud: bool,
}

impl Progress {
    pub fn update(&mut self, event: &Event) {
        match event {
            Event::Folder { roms } => {
                self.folders += 1;
                self.found += roms;
            }
            Event::Game(game) => {
                self.loaded += 1;
                self.saves += usize::from(game.save.is_some());
                self.flagged += usize::from(game.info.health != Health::Ok);
            }
            Event::Hidden => {
                self.hidden += 1;
                self.found = self.found.saturating_sub(1);
            }
            Event::Unreadable => self.unreadable += 1,
            Event::Downloading => self.cloud = true,
            Event::Spare(_) | Event::Finished(_) => {}
        }
    }

    /// Detected files that have not been read yet.
    pub fn remaining(&self) -> usize {
        self.found.saturating_sub(self.loaded + self.unreadable)
    }

    pub fn fraction(&self) -> f32 {
        if self.found == 0 {
            0.0
        } else {
            1.0 - self.remaining() as f32 / self.found as f32
        }
    }
}

/// A ROM that is not in the index yet.
struct Rom {
    path: PathBuf,
    stamp: Stamp,
    sidecars: Vec<PathBuf>,
}

/// Starts a scan for the games of one console. Dropping the receiver cancels it.
/// `homebrew` includes ROMs that are not games. `wake` is called after every event.
pub fn start(
    root: PathBuf,
    console: Console,
    homebrew: bool,
    index: Arc<Mutex<Index<RomInfo>>>,
    wake: impl Fn() + Send + Clone + 'static,
) -> Receiver<Event> {
    let (events, receiver) = channel();
    let (to_disk, on_disk) = channel();
    let (to_cloud, in_cloud) = channel();
    let walker = {
        let (events, wake, index) = (events.clone(), wake.clone(), index.clone());
        thread::spawn(move || {
            let readers = [&to_disk, &to_cloud];
            walk(&root, console, homebrew, &index, &events, readers, wake)
        })
    };
    let cloud_reader = {
        let (events, wake, index) = (events.clone(), wake.clone(), index.clone());
        thread::spawn(move || read_all(in_cloud, true, homebrew, &index, &events, wake))
    };
    thread::spawn(move || {
        read_all(on_disk, false, homebrew, &index, &events, &wake);
        let crashed = |_| Err(io::Error::other("the scan stopped unexpectedly"));
        let result = walker.join().unwrap_or_else(crashed);
        let result = result.and(cloud_reader.join().map(Ok).unwrap_or_else(crashed));
        let _ = events.send(Event::Finished(result));
        wake();
    });
    receiver
}

/// Reads ROMs that are not in the index yet, until there are no more or the
/// scan is cancelled.
fn read_all(
    roms: Receiver<Rom>,
    cloud: bool,
    homebrew: bool,
    index: &Mutex<Index<RomInfo>>,
    events: &Sender<Event>,
    wake: impl Fn(),
) {
    let delay = simulated_delay();
    for rom in roms {
        if cloud && events.send(Event::Downloading).is_err() {
            log::debug!("scan cancelled");
            return;
        }
        wake();
        thread::sleep(delay);
        let started = Instant::now();
        let info = match library::console_of(&rom.path) {
            Some(Console::Gba) => gba::read(&rom.path),
            _ => RomInfo::read(&rom.path),
        };
        let event = match info {
            Ok(info) => {
                log::debug!("read {} in {:.0?}", rom.path.display(), started.elapsed());
                // Saved right away, so that nothing is lost if we stop here.
                lock(index).insert(rom.path.clone(), rom.stamp, info.clone());
                let game = Game::new(rom.path, rom.stamp.size, info, rom.sidecars);
                report(game, homebrew)
            }
            Err(error) => {
                log::warn!("cannot read {}: {error}", rom.path.display());
                Event::Unreadable
            }
        };
        if events.send(event).is_err() {
            log::debug!("scan cancelled");
            return;
        }
        wake();
    }
}

/// Debug builds can imitate a slow disk with `CONCHIGLIA_SLOW_SCAN`, in
/// milliseconds per game, to see what loading looks like.
fn simulated_delay() -> Duration {
    let requested = std::env::var("CONCHIGLIA_SLOW_SCAN").ok();
    let millis = requested.filter(|_| cfg!(debug_assertions));
    Duration::from_millis(millis.and_then(|m| m.parse().ok()).unwrap_or(0))
}

fn lock(index: &Mutex<Index<RomInfo>>) -> MutexGuard<'_, Index<RomInfo>> {
    index.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Visits folders in alphabetical order, skipping hidden and symlinked ones.
fn walk(
    root: &Path,
    console: Console,
    homebrew: bool,
    index: &Mutex<Index<RomInfo>>,
    events: &Sender<Event>,
    [on_disk, in_cloud]: [&Sender<Rom>; 2],
    wake: impl Fn(),
) -> io::Result<()> {
    let mut pending = vec![(root.to_owned(), 0)];
    while let Some((dir, depth)) = pending.pop() {
        let listing = match Listing::read(&dir) {
            Ok(listing) => listing,
            Err(error) if depth == 0 => return Err(error),
            Err(error) => {
                log::warn!("skipping {}: {error}", dir.display());
                continue;
            }
        };
        let mut sidecars: HashMap<String, Vec<PathBuf>> = HashMap::new();
        // The folder above already took care of these.
        if depth == 0 || !dir.ends_with("saves") {
            let nested = Listing::read(&dir.join("saves")).unwrap_or_default();
            for path in listing.sidecars.into_iter().chain(nested.sidecars) {
                sidecars.entry(library::stem(&path)).or_default().push(path);
            }
        }
        // Saves of the other console are not without a game.
        let all = listing.roms.iter().chain(&listing.gba);
        let stems: HashSet<_> = all.map(|p| library::stem(p)).collect();
        let roms = match console {
            Console::Ds => listing.roms,
            Console::Gba => listing.gba,
        };
        let spare = sidecars.iter().filter(|(stem, _)| !stems.contains(*stem));
        for path in spare.flat_map(|(_, paths)| paths) {
            if library::is_save(path) {
                let _ = events.send(Event::Spare(path.clone()));
            }
        }
        let folder = Event::Folder { roms: roms.len() };
        if events.send(folder).is_err() {
            return Ok(());
        }
        wake();
        for path in roms {
            let sidecars = sidecars
                .get(&library::stem(&path))
                .cloned()
                .unwrap_or_default();
            let sent = match fs::metadata(&path) {
                Ok(metadata) => {
                    let stamp = Stamp::of(&metadata);
                    let known = lock(index).get(&path, stamp);
                    if let Some(info) = known {
                        let game = Game::new(path, stamp.size, info, sidecars);
                        events.send(report(game, homebrew)).is_ok()
                    } else {
                        let rom = Rom {
                            path,
                            stamp,
                            sidecars,
                        };
                        let cloud = is_in_cloud(&metadata);
                        let reader = if cloud { in_cloud } else { on_disk };
                        reader.send(rom).is_ok()
                    }
                }
                Err(error) => {
                    log::warn!("cannot read {}: {error}", path.display());
                    events.send(Event::Unreadable).is_ok()
                }
            };
            if !sent {
                return Ok(());
            }
        }
        wake();
        if depth < MAX_DEPTH {
            pending.extend(listing.folders.into_iter().rev().map(|d| (d, depth + 1)));
        }
    }
    Ok(())
}

fn report(game: Game, homebrew: bool) -> Event {
    if game.info.is_game() || homebrew {
        log_game(&game);
        Event::Game(Box::new(game))
    } else {
        log::debug!("{}: not a game, hidden", game.path.display());
        Event::Hidden
    }
}

fn log_game(game: &Game) {
    let code = &game.info.game_code;
    log::debug!(
        "{}: code {}, {}, {} bytes, {:?}, save {}",
        game.path.display(),
        if code.is_empty() { "none" } else { code },
        game.info.region(),
        game.size,
        game.info.health,
        game.save
            .as_ref()
            .map_or("none".into(), |s| s.path.display().to_string())
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nds::synthetic_rom;

    fn scan(root: &Path) -> (Vec<Game>, Progress, io::Result<()>) {
        let nowhere = tempfile::tempdir().unwrap();
        let index = Index::load(nowhere.path().join("index.jsonl"));
        scan_with(root, Arc::new(Mutex::new(index)))
    }

    fn scan_with(
        root: &Path,
        index: Arc<Mutex<Index<RomInfo>>>,
    ) -> (Vec<Game>, Progress, io::Result<()>) {
        scan_for(Console::Ds, root, index)
    }

    fn scan_for(
        console: Console,
        root: &Path,
        index: Arc<Mutex<Index<RomInfo>>>,
    ) -> (Vec<Game>, Progress, io::Result<()>) {
        let (mut games, mut progress) = (Vec::new(), Progress::default());
        for event in start(root.to_owned(), console, false, index, || {}) {
            progress.update(&event);
            match event {
                Event::Game(game) => games.push(*game),
                Event::Finished(result) => return (games, progress, result),
                _ => {}
            }
        }
        panic!("the scan never finished");
    }

    #[test]
    fn reports_games_saves_and_problems() {
        let dir = tempfile::tempdir().unwrap();
        let at = |f: &str| dir.path().join(f);
        fs::create_dir_all(at("a/.hidden")).unwrap();
        fs::create_dir_all(at("a/saves")).unwrap();
        let rom = synthetic_rom("T", "AAAE", "T", 0);
        for file in ["x.NDS", "a/y.nds", "a/.hidden/z.nds"] {
            fs::write(at(file), &rom).unwrap();
        }
        fs::write(at("short.nds"), &rom[..rom.len() - 1]).unwrap();
        fs::write(at("junk.nds"), "junk").unwrap();
        let tool = synthetic_rom("T", "####", "Tool", 0);
        fs::write(at("tool.nds"), tool).unwrap();
        fs::write(at("note.txt"), "").unwrap();
        fs::write(at("x.sav"), "1").unwrap();
        fs::write(at("a/saves/y.sav"), "1").unwrap();
        fs::write(at("a/saves/y.ml1"), "1").unwrap();

        let (games, progress, result) = scan(dir.path());
        result.unwrap();
        let expected = Progress {
            folders: 3,
            found: 4,
            loaded: 3,
            saves: 2,
            flagged: 1,
            unreadable: 1,
            hidden: 1,
            cloud: false,
        };
        assert_eq!(progress, expected);
        assert_eq!((progress.remaining(), progress.fraction()), (0, 1.0));

        // The quick path must agree with looking up each game on its own.
        for game in games {
            assert_eq!(game.sidecars, library::sidecars(&game.path));
        }
    }

    #[test]
    fn reports_saves_without_a_game() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("saves")).unwrap();
        fs::write(dir.path().join("a.nds"), synthetic_rom("T", "AAAE", "A", 0)).unwrap();
        for file in ["a.sav", "19.SAV", "x.ml1", "saves/a.sav", "saves/b.sav"] {
            fs::write(dir.path().join(file), "1").unwrap();
        }
        let nowhere = Index::load(dir.path().join("index.jsonl"));
        let events = start(
            dir.path().to_owned(),
            Console::Ds,
            false,
            Arc::new(Mutex::new(nowhere)),
            || {},
        );
        let mut spare: Vec<_> = events
            .into_iter()
            .filter_map(|e| match e {
                Event::Spare(path) => Some(library::stem(&path)),
                _ => None,
            })
            .collect();
        spare.sort();
        assert_eq!(spare, ["19", "b"]);
    }

    #[test]
    fn keeps_the_consoles_apart() {
        let dir = tempfile::tempdir().unwrap();
        let at = |f: &str| dir.path().join(f);
        fs::write(at("one.nds"), synthetic_rom("T", "AAAE", "One", 0)).unwrap();
        fs::write(at("two.gba"), gba::synthetic_rom("TWO", "BPEE")).unwrap();
        fs::write(at("tool.GBA"), gba::synthetic_rom("TOOL", "")).unwrap();
        for file in ["one.sav", "two.sav", "two.ss1", "lost.sav"] {
            fs::write(at(file), "1").unwrap();
        }
        let index = Arc::new(Mutex::new(Index::load(at("index.jsonl"))));
        // Twice, since the index is shared and gives the second answers.
        for _ in 0..2 {
            for (console, stem) in [(Console::Ds, "one"), (Console::Gba, "two")] {
                let events = start(dir.path().to_owned(), console, false, index.clone(), || {});
                let (mut games, mut spare) = (Vec::new(), Vec::new());
                for event in events {
                    match event {
                        Event::Game(game) => games.push(*game),
                        Event::Spare(path) => spare.push(library::stem(&path)),
                        _ => {}
                    }
                }
                let [game] = &games[..] else {
                    panic!("{} games", games.len());
                };
                assert_eq!((game.stem(), game.info.console), (stem.into(), console));
                assert_eq!(game.info.health, Health::Ok);
                assert_eq!(game.save.as_ref().unwrap().path, at(&format!("{stem}.sav")));
                assert_eq!(game.sidecars, library::sidecars(&game.path));
                assert_eq!(spare, ["lost"]);
            }
        }
        assert_eq!(scan_for(Console::Gba, dir.path(), index).1.hidden, 1);
    }

    #[test]
    fn known_files_are_not_opened_again() {
        let dir = tempfile::tempdir().unwrap();
        let (one, two) = (dir.path().join("1.nds"), dir.path().join("2.nds"));
        fs::write(&one, synthetic_rom("T", "AAAE", "One", 0)).unwrap();
        let index_file = dir.path().join("index.jsonl");
        let open = || Arc::new(Mutex::new(Index::load(index_file.clone())));
        assert_eq!(scan_with(dir.path(), open()).1.loaded, 1);

        // Same size and time, but useless content: only the index knows better.
        let stamp = fs::metadata(&one).unwrap();
        fs::write(&one, vec![0; stamp.len() as usize]).unwrap();
        let file = fs::File::options().write(true).open(&one).unwrap();
        file.set_modified(stamp.modified().unwrap()).unwrap();
        fs::write(&two, synthetic_rom("T", "BBBE", "Two", 0)).unwrap();

        let (games, ..) = scan_with(dir.path(), open());
        let mut codes: Vec<_> = games.iter().map(|g| g.info.game_code.clone()).collect();
        codes.sort();
        assert_eq!(codes, ["AAAE", "BBBE"]);
    }

    #[test]
    fn missing_folder_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        assert!(scan(&dir.path().join("missing")).2.is_err());
    }
}
