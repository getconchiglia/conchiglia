//! Lets a program play any save slot. It only looks for the save in one place, so that of
//! another slot goes there for as long as the game runs.
//!
//! What moves is written down first, in a small file. So the saves go back where they
//! belong even if Conchiglia or the device stops halfway: the next time, the files that are
//! there tell how far it got.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::store::{self, free_backup};

/// What runs a game.
pub trait Program: Clone + Serialize + DeserializeOwned {
    fn is_running(&self) -> bool;
}

/// One that takes the place of Conchiglia, and so has ended whenever this runs.
impl Program for () {
    fn is_running(&self) -> bool {
        false
    }
}

/// A slot whose save is where that of the first one belongs.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Swap<P> {
    /// Of the game, in the statistics.
    pub key: String,
    pub slot: u8,
    /// Where the program looks for the save.
    place: PathBuf,
    /// Where the save of the slot belongs.
    home: PathBuf,
    /// Where the save of the first slot waits, if there is one.
    aside: Option<PathBuf>,
    emulator: Option<P>,
}

/// Why the saves are not in their places.
#[derive(Debug)]
pub enum Held {
    /// The game is still running.
    Running,
    Failed(io::Error),
}

/// Puts the save of a slot, in `home`, at the `place` where the program looks for it.
/// `notes` is the file that remembers what was moved.
pub fn begin<P: Program>(
    notes: &Path,
    key: &str,
    slot: u8,
    place: &Path,
    home: &Path,
) -> io::Result<()> {
    let mut swaps: Vec<Swap<P>> = store::load(notes);
    if swaps.iter().any(|s| s.place == place) {
        return Err(io::Error::other("the save of the last game is still there"));
    }
    let is_taken = place.try_exists()?;
    let swap = Swap {
        key: key.to_owned(),
        slot,
        place: place.to_owned(),
        home: home.to_owned(),
        aside: is_taken.then(|| free_backup(place)).transpose()?,
        emulator: None,
    };
    swaps.push(swap.clone());
    store::save(notes, &swaps)?;
    log::info!("{} takes the place of {}", home.display(), place.display());
    let result = swap.begin();
    if result.is_err() {
        let _ = put_back::<P>(notes);
    }
    result
}

/// Remembers which program has the last save that was put in place.
pub fn follow<P: Program>(notes: &Path, emulator: Option<P>) -> io::Result<()> {
    let mut swaps: Vec<Swap<P>> = store::load(notes);
    if let Some(swap) = swaps.last_mut() {
        swap.emulator = emulator;
    }
    store::save(notes, &swaps)
}

/// The slot that a program is still playing, started before Conchiglia was closed.
pub fn running<P: Program>(notes: &Path) -> Option<(Swap<P>, P)> {
    let swaps: Vec<Swap<P>> = store::load(notes);
    swaps.into_iter().find_map(|swap| {
        let emulator = swap.emulator.clone().filter(P::is_running)?;
        Some((swap, emulator))
    })
}

/// Puts all saves back where they belong, and returns the places that have changed.
/// Those on a drive that is not there now have to wait.
pub fn put_back<P: Program>(notes: &Path) -> Result<Vec<PathBuf>, Held> {
    let mut swaps: Vec<Swap<P>> = store::load(notes);
    let mut changed = Vec::new();
    let mut problem = None;
    swaps.retain(|swap| {
        if swap.emulator.as_ref().is_some_and(P::is_running) {
            problem.get_or_insert(Held::Running);
            return true;
        }
        if !swap.place.parent().is_some_and(Path::is_dir) {
            return true;
        }
        match swap.end() {
            Ok(()) => {
                log::info!("{} is back", swap.home.display());
                changed.push(swap.place.clone());
                false
            }
            Err(error) => {
                problem = Some(Held::Failed(error));
                true
            }
        }
    });
    if !changed.is_empty()
        && let Err(error) = store::save(notes, &swaps)
    {
        // Harmless: the files will tell that there is nothing left to do.
        log::warn!("could not save {}: {error}", notes.display());
    }
    problem.map_or(Ok(changed), Err)
}

impl<P> Swap<P> {
    fn begin(&self) -> io::Result<()> {
        // Some programs make it only when they are opened for the first time.
        if let Some(folder) = self.place.parent() {
            fs::create_dir_all(folder)?;
        }
        if let Some(aside) = &self.aside {
            fs::rename(&self.place, aside)?;
        }
        if self.home.try_exists()? {
            fs::rename(&self.home, &self.place)?;
        }
        Ok(())
    }

    /// Works from any point at which [`Swap::begin`] or this may have stopped.
    fn end(&self) -> io::Result<()> {
        let is_there = self.place.try_exists()?;
        match &self.aside {
            // It has not left yet, or is back already.
            Some(aside) if !aside.try_exists()? => Ok(()),
            Some(aside) => {
                if is_there {
                    self.go_home()?;
                }
                fs::rename(aside, &self.place)
            }
            // If the slot is at home, this is a new save of the first one.
            None if is_there && !self.home.try_exists()? => self.go_home(),
            None => Ok(()),
        }
    }

    fn go_home(&self) -> io::Result<()> {
        if self.home.try_exists()? {
            fs::rename(&self.home, free_backup(&self.home)?)?;
        }
        if let Some(folder) = self.home.parent() {
            fs::create_dir_all(folder)?;
        }
        fs::rename(&self.place, &self.home)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
    struct Fake {
        runs: bool,
    }

    impl Program for Fake {
        fn is_running(&self) -> bool {
            self.runs
        }
    }

    fn put_back(notes: &Path) -> Result<Vec<PathBuf>, Held> {
        super::put_back::<Fake>(notes)
    }

    /// Windows refuses while an antivirus still reads what was just written inside.
    fn move_folder(from: &Path, to: &Path) {
        for _ in 0..50 {
            if fs::rename(from, to).is_ok() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        fs::rename(from, to).unwrap();
    }

    struct Folder(tempfile::TempDir);

    impl Folder {
        fn new(files: &[(&str, &str)]) -> Self {
            let folder = Self(tempfile::tempdir().unwrap());
            for (name, content) in files {
                let path = folder.path(name);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, content).unwrap();
            }
            folder
        }

        fn path(&self, name: &str) -> PathBuf {
            self.0.path().join("roms").join(name)
        }

        fn notes(&self) -> PathBuf {
            self.0.path().join("playing.json")
        }

        fn begin(&self) -> io::Result<()> {
            let (place, home) = (self.path("a.sav"), self.path("saves/a.sav2"));
            begin::<Fake>(&self.notes(), "A", 2, &place, &home)
        }

        fn files(&self) -> BTreeMap<String, String> {
            let mut files = BTreeMap::new();
            for folder in ["", "saves"] {
                for entry in fs::read_dir(self.path(folder)).into_iter().flatten() {
                    let path = entry.unwrap().path();
                    if path.is_file() {
                        let name = path.strip_prefix(self.path("")).unwrap().to_owned();
                        let content = fs::read_to_string(&path).unwrap();
                        files.insert(name.to_str().unwrap().replace('\\', "/"), content);
                    }
                }
            }
            files
        }
    }

    fn files(files: &[(&str, &str)]) -> BTreeMap<String, String> {
        let own = |(name, content): &(&str, &str)| (name.to_string(), content.to_string());
        files.iter().map(own).collect()
    }

    #[test]
    fn plays_another_slot_and_puts_all_back() {
        let folder = Folder::new(&[("a.sav", "main"), ("saves/a.sav2", "two")]);
        folder.begin().unwrap();
        assert_eq!(
            folder.files(),
            files(&[("a.sav", "two"), ("a.sav.bak", "main")])
        );
        assert!(folder.begin().is_err(), "it is in use");
        fs::write(folder.path("a.sav"), "two, later").unwrap();
        assert_eq!(put_back(&folder.notes()).unwrap(), [folder.path("a.sav")]);
        let after = files(&[("a.sav", "main"), ("saves/a.sav2", "two, later")]);
        assert_eq!(folder.files(), after);
        assert!(put_back(&folder.notes()).unwrap().is_empty());
        assert_eq!(folder.files(), after);
    }

    #[test]
    fn a_new_slot_starts_from_nothing() {
        // Without and with progress in it at the end, and in the first one.
        for main in [None, Some(("a.sav", "main"))] {
            for played in [None, Some(("saves/a.sav2", "new"))] {
                let folder = Folder::new(main.as_slice());
                fs::create_dir_all(folder.path("")).unwrap();
                folder.begin().unwrap();
                assert!(!folder.path("a.sav").exists());
                if let Some((_, content)) = played {
                    fs::write(folder.path("a.sav"), content).unwrap();
                }
                put_back(&folder.notes()).unwrap();
                let left: Vec<_> = main.into_iter().chain(played).collect();
                assert_eq!(folder.files(), files(&left));
            }
        }
    }

    #[test]
    fn recovers_from_a_stop_at_any_point() {
        let whole = [("a.sav", "main"), ("saves/a.sav2", "two")];
        let moves = [
            ("a.sav", "a.sav.bak"),
            ("saves/a.sav2", "a.sav"),
            ("a.sav", "saves/a.sav2"),
            ("a.sav.bak", "a.sav"),
        ];
        for done in 0..=moves.len() {
            let folder = Folder::new(&whole);
            let swap = Swap::<Fake> {
                key: "A".into(),
                slot: 2,
                place: folder.path("a.sav"),
                home: folder.path("saves/a.sav2"),
                aside: Some(folder.path("a.sav.bak")),
                emulator: None,
            };
            store::save(&folder.notes(), &vec![swap]).unwrap();
            for (from, to) in &moves[..done] {
                fs::rename(folder.path(from), folder.path(to)).unwrap();
            }
            put_back(&folder.notes()).unwrap();
            assert_eq!(folder.files(), files(&whole), "after {done} moves");
        }
    }

    #[test]
    fn nothing_is_overwritten() {
        let folder = Folder::new(&[
            ("a.sav", "main"),
            ("a.sav.bak", "old"),
            ("saves/a.sav2", "two"),
        ]);
        folder.begin().unwrap();
        // Something else has put a file there in the meantime.
        fs::write(folder.path("saves/a.sav2"), "other").unwrap();
        put_back(&folder.notes()).unwrap();
        let after = [
            ("a.sav", "main"),
            ("a.sav.bak", "old"),
            ("saves/a.sav2", "two"),
            ("saves/a.sav2.bak", "other"),
        ];
        assert_eq!(folder.files(), files(&after));
    }

    #[test]
    fn waits_for_the_drive() {
        let folder = Folder::new(&[("a.sav", "main"), ("saves/a.sav2", "two")]);
        folder.begin().unwrap();
        let root = folder.0.path();
        let (here, away) = (root.join("roms"), root.join("away"));
        move_folder(&here, &away);
        assert!(put_back(&folder.notes()).unwrap().is_empty());
        move_folder(&away, &here);
        assert_eq!(put_back(&folder.notes()).unwrap().len(), 1);
        assert_eq!(
            folder.files(),
            files(&[("a.sav", "main"), ("saves/a.sav2", "two")])
        );
    }

    #[test]
    fn waits_for_the_program() {
        let folder = Folder::new(&[("a.sav", "main"), ("saves/a.sav2", "two")]);
        folder.begin().unwrap();
        let notes = folder.notes();
        follow(&notes, Some(Fake { runs: true })).unwrap();
        assert!(matches!(put_back(&notes), Err(Held::Running)));
        let (swap, program) = running::<Fake>(&notes).unwrap();
        assert_eq!((&*swap.key, swap.slot, program.runs), ("A", 2, true));
        follow(&notes, Some(Fake { runs: false })).unwrap();
        assert!(running::<Fake>(&notes).is_none());
        assert_eq!(put_back(&notes).unwrap().len(), 1);
    }

    #[test]
    fn makes_the_folder_that_the_program_uses() {
        let folder = Folder::new(&[("saves/a.sav2", "two")]);
        let (notes, home) = (folder.notes(), folder.path("saves/a.sav2"));
        let place = folder.path("program/a.sav");
        begin::<()>(&notes, "A", 2, &place, &home).unwrap();
        assert_eq!(fs::read(&place).unwrap(), b"two");
        assert!(running::<()>(&notes).is_none());
        assert_eq!(super::put_back::<()>(&notes).unwrap(), [place]);
        assert_eq!(fs::read(home).unwrap(), b"two");
    }
}
