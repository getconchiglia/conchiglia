//! Remembers what was read from each ROM or save, so that a file is opened only
//! once.
//!
//! This matters most when opening a file is slow: on network drives, SD cards,
//! and above all in iCloud, where it downloads the entire game. An entry is
//! valid for as long as the size and modification time of the file, both of
//! which can be checked without opening it, stay the same.
//!
//! The index is a log with one JSON document per line. Every game is added the
//! moment it is read, so an interrupted scan continues where it stopped.

use std::collections::HashMap;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::rename::Move;
use crate::store::{modified, write_atomic};

/// What identifies a version of a file without opening it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stamp {
    pub size: u64,
    /// Nanoseconds since 1970.
    modified: u64,
}

impl Stamp {
    pub fn of(metadata: &fs::Metadata) -> Self {
        let modified = metadata.modified().ok();
        let age = modified.and_then(|m| m.duration_since(UNIX_EPOCH).ok());
        Self {
            size: metadata.len(),
            modified: age.map_or(0, |a| a.as_nanos() as u64),
        }
    }

    /// With the date also where the standard library does not know it: see [`modified`].
    pub fn dated(path: &Path) -> io::Result<Self> {
        let mut stamp = Self::of(&fs::metadata(path)?);
        if stamp.modified == 0 {
            stamp.modified = modified(path) * 1_000_000_000;
        }
        Ok(stamp)
    }
}

/// Whether macOS keeps only a stand-in for the file on this disk.
#[cfg(target_os = "macos")]
pub fn is_in_cloud(metadata: &fs::Metadata) -> bool {
    use std::os::macos::fs::MetadataExt;
    const SF_DATALESS: u32 = 0x4000_0000;
    metadata.st_flags() & SF_DATALESS != 0
}

#[cfg(not(target_os = "macos"))]
pub fn is_in_cloud(_metadata: &fs::Metadata) -> bool {
    false
}

#[derive(Clone, Serialize, Deserialize)]
struct Entry<T> {
    path: PathBuf,
    stamp: Stamp,
    info: T,
}

pub struct Index<T> {
    file: PathBuf,
    entries: HashMap<PathBuf, Entry<T>>,
    /// Opened by the first addition. Opening it every time is slow on a 3DS.
    log: Option<fs::File>,
}

impl<T: Clone + Serialize + DeserializeOwned> Index<T> {
    pub fn load(file: PathBuf) -> Self {
        let text = fs::read(&file).unwrap_or_default();
        let mut entries = HashMap::new();
        let mut lines = 0;
        for line in text.split(|b| *b == b'\n').filter(|l| !l.is_empty()) {
            lines += 1;
            // The last line may be cut short if the app was killed.
            if let Ok(entry) = serde_json::from_slice::<Entry<T>>(line) {
                entries.insert(entry.path.clone(), entry);
            }
        }
        log::debug!("the index {} knows {} files", file.display(), entries.len());
        let index = Self {
            file,
            entries,
            log: None,
        };
        let damaged = !text.is_empty() && !text.ends_with(b"\n");
        if damaged || lines > index.entries.len() * 2 + 50 {
            index.rewrite();
        }
        index
    }

    pub fn get(&self, path: &Path, stamp: Stamp) -> Option<T> {
        self.entries
            .get(path)
            .filter(|e| e.stamp == stamp)
            .map(|e| e.info.clone())
    }

    pub fn insert(&mut self, path: PathBuf, stamp: Stamp, info: T) {
        self.add(Entry { path, stamp, info });
    }

    /// Keeps the entries of renamed games.
    pub fn follow(&mut self, moves: &[Move]) {
        for step in moves {
            if let Some(mut entry) = self.entries.remove(&step.from) {
                entry.path = step.to.clone();
                self.add(entry);
            }
        }
    }

    fn add(&mut self, entry: Entry<T>) {
        if let Err(error) = self.append(&entry) {
            log::warn!("could not update {}: {error}", self.file.display());
        }
        self.entries.insert(entry.path.clone(), entry);
    }

    fn append(&mut self, entry: &Entry<T>) -> io::Result<()> {
        let mut line = serde_json::to_vec(entry)?;
        line.push(b'\n');
        let log = match &mut self.log {
            Some(log) => log,
            None => {
                if let Some(parent) = self.file.parent() {
                    fs::create_dir_all(parent)?;
                }
                let log = fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&self.file)?;
                self.log.insert(log)
            }
        };
        log.write_all(&line)
    }

    /// Drops outdated lines.
    fn rewrite(&self) {
        let mut text = Vec::new();
        for entry in self.entries.values() {
            if serde_json::to_writer(&mut text, entry).is_ok() {
                text.push(b'\n');
            }
        }
        if let Err(error) = write_atomic(&self.file, &text) {
            log::warn!("could not clean up {}: {error}", self.file.display());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nds::{Language, RomInfo, synthetic_rom};

    fn sample(dir: &Path) -> (PathBuf, Stamp, RomInfo) {
        let path = dir.join("a.nds");
        fs::write(&path, synthetic_rom("T", "AMCE", "Kart\nMe", 0x1F)).unwrap();
        let stamp = Stamp::of(&fs::metadata(&path).unwrap());
        let info = RomInfo::read(&path).unwrap();
        (path, stamp, info)
    }

    #[test]
    fn survives_a_restart_and_a_cut_line() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sub/index.jsonl");
        let (path, stamp, info) = sample(dir.path());
        Index::load(file.clone()).insert(path.clone(), stamp, info.clone());
        let mut text = fs::read(&file).unwrap();
        text.extend(b"{\"path\":\"/half");
        fs::write(&file, text).unwrap();

        let mut index = Index::<RomInfo>::load(file.clone());
        let known = index.get(&path, stamp).unwrap();
        assert_eq!(known.title(Language::English).unwrap(), "Kart");
        assert_eq!(known.icon, info.icon);

        // New entries must not be glued to the damaged line.
        index.insert(dir.path().join("b.nds"), stamp, info);
        let index = Index::<RomInfo>::load(file);
        assert!(index.get(&dir.path().join("b.nds"), stamp).is_some());
        assert!(index.get(&path, stamp).is_some());
    }

    #[test]
    fn notices_changes_and_follows_renames() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("index.jsonl");
        let (path, stamp, info) = sample(dir.path());
        let mut index = Index::load(file.clone());
        index.insert(path.clone(), stamp, info);
        let changed = Stamp {
            size: stamp.size + 1,
            ..stamp
        };
        assert!(index.get(&path, changed).is_none());

        let to = dir.path().join("Kart.nds");
        index.follow(&[Move {
            from: path.clone(),
            to: to.clone(),
        }]);
        assert!(index.get(&path, stamp).is_none());
        assert!(Index::<RomInfo>::load(file).get(&to, stamp).is_some());
    }
}
