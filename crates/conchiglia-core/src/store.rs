//! Small JSON files, and the play statistics kept in one of them.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

/// Reads a JSON file. A damaged file is set aside rather than overwritten.
pub fn load<T: DeserializeOwned + Default>(path: &Path) -> T {
    let Ok(text) = fs::read_to_string(path) else {
        return T::default();
    };
    log::debug!("read {}", path.display());
    serde_json::from_str(&text).unwrap_or_else(|error| {
        log::warn!("{} is damaged, starting fresh: {error}", path.display());
        let _ = fs::rename(path, path.with_extension("json.bak"));
        T::default()
    })
}

/// Writes through a temporary file so a crash cannot leave half a document.
pub fn save<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    write_atomic(path, &serde_json::to_vec_pretty(value)?)
}

/// When a file was changed, in Unix seconds, or 0 if that is not known.
#[cfg(not(target_os = "horizon"))]
pub fn modified(path: &Path) -> u64 {
    let date = fs::metadata(path).and_then(|m| m.modified());
    date.map_or(0, crate::library::unix_seconds)
}

/// The same on a 3DS, where the standard library knows no dates.
#[cfg(target_os = "horizon")]
pub fn modified(path: &Path) -> u64 {
    unsafe extern "C" {
        /// Of libctru, which every program for the console has.
        fn archive_getmtime(name: *const std::ffi::c_char, seconds: *mut u64) -> i32;
    }
    let Ok(name) = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()) else {
        return 0;
    };
    let mut seconds = 0;
    // SAFETY: the name ends with a zero, and both pointers outlive the call.
    let result = unsafe { archive_getmtime(name.as_ptr(), &mut seconds) };
    if result == 0 { seconds } else { 0 }
}

pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let temporary = path.with_extension("tmp");
    let mut file = fs::File::create(&temporary)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    // The 3DS refuses to rename over an existing file.
    if cfg!(target_os = "horizon") && path.exists() {
        fs::remove_file(path)?;
    }
    fs::rename(temporary, path)?;
    log::debug!("wrote {} ({} bytes)", path.display(), bytes.len());
    Ok(())
}

/// Where to keep a file that is about to be replaced: `a.sav.bak`, or `a.sav.bak2` and
/// so on, since an older one may be the only good one.
pub fn free_backup(path: &Path) -> io::Result<PathBuf> {
    let mut number = 1;
    loop {
        let mut backup = OsString::from(path);
        backup.push(".bak");
        if number > 1 {
            backup.push(number.to_string());
        }
        let backup = PathBuf::from(backup);
        if !backup.try_exists()? {
            return Ok(backup);
        }
        number += 1;
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PlayStats {
    pub seconds: u64,
    pub sessions: u32,
    /// Unix seconds.
    pub last_played: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Stats(BTreeMap<String, PlayStats>);

impl Stats {
    pub fn get(&self, key: &str) -> Option<&PlayStats> {
        self.0.get(key)
    }

    pub fn record(&mut self, key: &str, ended: u64, length: Duration) {
        let entry = self.0.entry(key.to_owned()).or_default();
        entry.seconds += length.as_secs();
        entry.sessions += 1;
        entry.last_played = entry.last_played.max(ended);
    }

    /// Goes on with another key, for games whose key changes with the name of the file.
    pub fn follow(&mut self, from: &str, to: &str) {
        if from != to
            && let Some(old) = self.0.remove(from)
        {
            let entry = self.0.entry(to.to_owned()).or_default();
            entry.seconds += old.seconds;
            entry.sessions += old.sessions;
            entry.last_played = entry.last_played.max(old.last_played);
        }
    }
}
