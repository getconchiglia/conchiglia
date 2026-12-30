//! Decides which copy of a save is the good one: the one here or that of the
//! server.
//!
//! We remember what both had in common the last time. If only one has changed since
//! then, it wins, whatever the clocks say. If both have, the most recent wins, and
//! the other one is never lost: the server keeps the revisions before the last, and
//! a file that is replaced here leaves a `.bak` beside it.
//!
//! The date of a file is not enough to know whether it has changed: nds-bootstrap
//! writes into saves without touching it. So saves of games started since the last
//! time are read again. Where the date never means anything, all of them are.
//!
//! What both had in common is also kept as a file, so that only the difference has to
//! travel.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

use super::{Client, Done, Error, MAX_SAVE, Marks, Outcome, Save, Transport, Upload};
use super::{compress, decompress, hash, is_blank, is_valid_key, used};
use crate::index::Stamp;
use crate::library::{Game, unix_seconds};
use crate::saves::Format;
use crate::slots::{self, Names};
use crate::store::{free_backup, modified, write_atomic};

/// How often to try again when another device keeps uploading the same save.
const ATTEMPTS: usize = 3;

/// A save to share.
#[derive(Clone, Debug)]
pub struct Item {
    /// The same on every device.
    pub key: String,
    /// The name of the game, only shown to the user.
    pub title: String,
    /// Where it is, or where it will be.
    pub path: PathBuf,
    /// When the game was last started, by our clock. Only needed where playing does
    /// not change the date of the save.
    pub played: Option<u64>,
    /// How the program used here writes it.
    pub format: Format,
}

/// What a save here and the one on the server had in common.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Common {
    path: PathBuf,
    stamp: Stamp,
    hash: String,
    revision: u64,
    /// By our clock.
    at: u64,
}

impl Common {
    /// Whether that is still the save on the server. The revision alone does not tell:
    /// they start over when the user removes a save there.
    fn is(&self, remote: &Save) -> bool {
        self.revision == remote.revision && self.hash == remote.hash
    }
}

/// To be kept from one time to the next. If it is lost, equal saves are recognized
/// and the most recent of the others wins.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    account: String,
    /// See [`super::News::mark`]. It stands for what is in `remote`.
    mark: String,
    /// What is on the server.
    remote: BTreeMap<String, Save>,
    saves: BTreeMap<String, Common>,
    /// The saves deleted here that still are on the server, with the revision they had.
    deleted: BTreeMap<String, u64>,
    /// How far ahead of ours the clock of the server is, more or less.
    ahead: i64,
}

impl State {
    /// The save that was on the server the last time, unless it was deleted.
    pub fn remote(&self, key: &str) -> Option<&Save> {
        let save = self.remote.get(key).filter(|s| !s.is_deletion())?;
        (self.deleted.get(key) != Some(&save.revision)).then_some(save)
    }

    /// When that save was made, by our clock.
    pub fn date(&self, key: &str) -> Option<u64> {
        let save = self.remote(key)?;
        Some(save.modified.saturating_add_signed(-self.ahead))
    }

    /// Whether the server may have saves of a GBA game that was not recognized yet: there
    /// are some of a game with the same code, or of others without any.
    pub fn may_have(&self, game: &Game) -> bool {
        let code = &game.info.game_code;
        let is_like = |key: &str| match key.strip_prefix("gba:") {
            Some(rest) if code.is_empty() => !rest.contains('-'),
            Some(rest) => rest
                .split_once('-')
                .is_some_and(|(theirs, _)| theirs == code),
            None => false,
        };
        let mut saves = self.remote.iter();
        saves.any(|(key, save)| !save.is_deletion() && is_like(key))
    }

    /// Whether nothing has changed on either side since the last time. The save is only read
    /// where its date tells nothing.
    pub fn is_settled(&self, item: &Item) -> bool {
        let known = self.saves.get(&item.key).filter(|k| k.path == item.path);
        let (Some(known), Some(there)) = (known, self.remote.get(&item.key)) else {
            return false;
        };
        if !known.is(there) {
            return false;
        }
        if !item.format.is_dated() {
            let save = fs::read(&item.path).and_then(|file| item.format.decode(file));
            return save.is_ok_and(|save| hash(&save) == known.hash);
        }
        // The same second counts, as it is not known which came first.
        let was_played = item.played.is_some_and(|p| p >= known.at);
        !was_played && Stamp::dated(&item.path).is_ok_and(|now| now == known.stamp)
    }

    /// The user has deleted a save here. The server will do the same the next time,
    /// unless another device has gone on with it.
    pub fn delete(&mut self, key: &str) {
        self.saves.remove(key);
        if let Some(save) = self.remote(key) {
            let revision = save.revision;
            self.deleted.insert(key.to_owned(), revision);
        }
    }

    /// Whether the server still has to hear that a save was deleted here.
    pub(crate) fn is_deleted(&self, key: &str) -> bool {
        self.deleted.contains_key(key)
    }

    /// We have changed something on the server.
    fn follow(&mut self, marks: Marks) {
        // Otherwise others have too, and we still have to hear about that.
        if self.mark == marks.before {
            self.mark = marks.mark;
        }
    }
}

/// What a device keeps for sharing its saves.
pub struct Local<'a> {
    pub state: &'a mut State,
    pub names: &'a mut Names,
    /// A folder for copies of the saves as they are on the server.
    pub copies: &'a Path,
}

#[derive(Debug, Default)]
pub struct Report {
    pub uploaded: usize,
    /// The files that were written.
    pub downloaded: Vec<PathBuf>,
    /// The backups of saves that had progress of their own.
    pub replaced: Vec<PathBuf>,
    /// The saves deleted here that now are deleted on the server too.
    pub deleted: usize,
    /// The files that were put aside, because they were deleted on another device.
    pub removed: Vec<PathBuf>,
    /// Files that could not be read or written, and why.
    pub failed: Vec<(PathBuf, io::Error)>,
    /// `progress` asked to stop.
    pub stopped: bool,
    /// What put an end to it. Everything above is valid nonetheless.
    pub error: Option<Error>,
}

impl Report {
    pub fn is_complete(&self) -> bool {
        self.failed.is_empty() && !self.stopped && self.error.is_none()
    }

    /// How many saves were sent, whether uploaded or deleted.
    pub fn sent(&self) -> usize {
        self.uploaded + self.deleted
    }

    /// How many saves have changed here.
    pub fn received(&self) -> usize {
        self.downloaded.len() + self.removed.len()
    }

    /// Whether a file was changed here.
    pub fn has_changed(&self, save: &Path) -> bool {
        let changed = self.downloaded.iter().chain(&self.removed);
        changed.into_iter().any(|path| path == save)
    }
}

/// How a save here differs from the one on the server.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Difference {
    /// The one here would be sent. Otherwise, it would be replaced.
    pub is_newer_here: bool,
    /// Both have changed since the last time.
    pub is_conflict: bool,
    /// When each was made, by our clock. `None` if there is none.
    pub here: Option<u64>,
    pub there: Option<u64>,
}

/// Makes saves the same here and on the server. `items` chooses them when it is known
/// what the server has. `progress` gets how many are done and how many there are, and
/// returns whether to go on.
pub fn sync<T: Transport>(
    client: &Client<T>,
    local: Local,
    items: impl FnOnce(&State, &Names) -> Vec<Item>,
    progress: impl FnMut(usize, usize) -> bool,
) -> Report {
    let mut report = Report::default();
    let result = Task::start(client, local, &mut report).and_then(|mut task| {
        let items = items(task.state, task.names);
        task.run(items, progress)
    });
    report.error = result.err();
    report
}

/// Tells whether a save is the same here and on the server, without changing it. Only
/// what has changed on the server since the last time is asked.
pub fn compare<T: Transport>(
    client: &Client<T>,
    local: Local,
    item: &Item,
) -> Result<Option<Difference>, Error> {
    let mut report = Report::default();
    let mut task = Task::start(client, local, &mut report)?;
    task.compare(item).map_err(|failure| match failure {
        Failure::File(error) => Error::File(error),
        Failure::Cloud(error) => error,
    })
}

/// Two files of the same game would replace each other over and over. Only the
/// most recent save counts. If several games use the same file, nobody can tell whose
/// save it is, so it stays here.
fn without_copies(mut items: Vec<Item>) -> Vec<Item> {
    let mut owners: BTreeMap<PathBuf, BTreeSet<String>> = BTreeMap::new();
    for item in &items {
        let keys = owners.entry(item.path.clone()).or_default();
        keys.insert(item.key.clone());
    }
    items.retain(|item| {
        let is_clear = owners[&item.path].len() == 1;
        if !is_clear {
            log::warn!("{} belongs to several games", item.path.display());
        }
        is_clear
    });
    let mut chosen: BTreeMap<String, (u64, Item)> = BTreeMap::new();
    let mut order = Vec::new();
    for item in items {
        if !is_valid_key(&item.key) {
            log::warn!("{} has no usable key", item.path.display());
            continue;
        }
        let Some((time, now)) = chosen.get_mut(&item.key) else {
            order.push(item.key.clone());
            // Only looked up when there is something to compare it with.
            chosen.insert(item.key.clone(), (u64::MAX, item));
            continue;
        };
        if *time == u64::MAX {
            *time = modified(&now.path);
        }
        let other = modified(&item.path);
        if other > *time {
            (*time, *now) = (other, item);
        }
    }
    order
        .iter()
        .filter_map(|key| chosen.remove(key))
        .map(|(_, item)| item)
        .collect()
}

enum Failure {
    /// Concerns a single save.
    File(io::Error),
    Cloud(Error),
}

impl From<io::Error> for Failure {
    fn from(error: io::Error) -> Self {
        Self::File(error)
    }
}

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        Self::Cloud(error)
    }
}

/// The progress in a file.
struct Progress {
    data: Vec<u8>,
    hash: String,
    /// By the clock of the server.
    modified: u64,
}

/// What is to be done with a save.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Verdict {
    /// There is no save on either side.
    Nothing,
    Same,
    Upload {
        conflict: bool,
    },
    Download {
        conflict: bool,
    },
    /// It was deleted on another device.
    Remove,
}

fn decide(known: Option<&Common>, here: Option<&Progress>, there: Option<&Save>) -> Verdict {
    match (here, there) {
        (None, None) => Verdict::Nothing,
        (None, Some(there)) if there.is_deletion() => Verdict::Nothing,
        (None, Some(_)) => Verdict::Download { conflict: false },
        (Some(_), None) => Verdict::Upload { conflict: false },
        (Some(here), Some(there)) if here.hash == there.hash => Verdict::Same,
        (Some(here), Some(there)) => {
            let changed_here = known.is_none_or(|k| k.hash != here.hash);
            let changed_there = known.is_none_or(|k| !k.is(there));
            let conflict = changed_here && changed_there;
            if there.is_deletion() {
                // Progress that nobody else has is worth more.
                if changed_here {
                    Verdict::Upload { conflict: false }
                } else {
                    Verdict::Remove
                }
            } else if changed_here && (!changed_there || here.modified > there.modified) {
                Verdict::Upload { conflict }
            } else {
                Verdict::Download { conflict }
            }
        }
    }
}

struct Task<'a, T> {
    client: &'a Client<T>,
    state: &'a mut State,
    names: &'a mut Names,
    copies: &'a Path,
    now: u64,
    /// How far ahead of ours the clock of the server is.
    ahead: i64,
    report: &'a mut Report,
}

impl<'a, T: Transport> Task<'a, T> {
    /// Finds out what has changed on the server.
    fn start(
        client: &'a Client<T>,
        local: Local<'a>,
        report: &'a mut Report,
    ) -> Result<Self, Error> {
        let Local {
            state,
            names,
            copies,
        } = local;
        if state.account != client.account() {
            *state = State {
                account: client.account(),
                ..Default::default()
            };
        }
        let news = client.news(&state.mark)?;
        if news.all {
            state.remote.clear();
        }
        for save in news.saves {
            // What was removed on the web page may be sent again, with its name.
            if save.revision == 0 {
                state.remote.remove(&save.key);
                continue;
            }
            if !names.is_new(&save.key) {
                names.settle(&save.key, &save.name);
            }
            state.remote.insert(save.key.clone(), save);
        }
        state.mark = news.mark;
        let now = unix_seconds(SystemTime::now());
        let ahead = news.now as i64 - now as i64;
        // Not for every second, or the state would always have to be written.
        if ahead.abs_diff(state.ahead) > 30 {
            state.ahead = ahead;
        }
        Ok(Self {
            client,
            state,
            names,
            copies,
            now,
            ahead,
            report,
        })
    }

    fn run(
        &mut self,
        items: Vec<Item>,
        mut progress: impl FnMut(usize, usize) -> bool,
    ) -> Result<(), Error> {
        let mut full = false;
        let items = without_copies(items);
        let total = items.len();
        for (done, item) in items.into_iter().enumerate() {
            if !progress(done, total) {
                self.report.stopped = true;
                return Ok(());
            }
            // It would be refused too.
            if full && self.state.remote(&item.key).is_none() {
                continue;
            }
            match self.sync(&item) {
                Ok(()) => {}
                Err(Failure::File(error)) => {
                    log::warn!("{}: {error}", item.path.display());
                    self.report.failed.push((item.path, error));
                }
                Err(Failure::Cloud(Error::Full)) => full = true,
                Err(Failure::Cloud(error)) => return Err(error),
            }
        }
        self.send_names()?;
        progress(total, total);
        if full { Err(Error::Full) } else { Ok(()) }
    }

    fn compare(&mut self, item: &Item) -> Result<Option<Difference>, Failure> {
        let Some(here) = self.look(item)? else {
            return Ok(None);
        };
        if here.is_none() && self.state.is_deleted(&item.key) {
            return Ok(None);
        }
        let there = self.state.remote.get(&item.key).cloned();
        let known = self.known(item);
        let (is_newer_here, is_conflict) = match decide(known, here.as_ref(), there.as_ref()) {
            Verdict::Nothing => return Ok(None),
            Verdict::Same => {
                let (here, there) = here.zip(there).expect("there are two");
                self.agree(item, &there, &here.data)?;
                return Ok(None);
            }
            Verdict::Upload { conflict } => (true, conflict),
            Verdict::Download { conflict } => (false, conflict),
            Verdict::Remove => (false, false),
        };
        let ours = |time: u64| time.saturating_add_signed(-self.ahead);
        let there = there.filter(|s| !s.is_deletion());
        Ok(Some(Difference {
            is_newer_here,
            is_conflict,
            here: here.map(|h| ours(h.modified)),
            there: there.map(|s| ours(s.modified)),
        }))
    }

    fn sync(&mut self, item: &Item) -> Result<(), Failure> {
        let Some(here) = self.look(item)? else {
            return Ok(());
        };
        if here.is_none() && self.state.is_deleted(&item.key) {
            return self.send_deletion(item);
        }
        self.state.deleted.remove(&item.key);
        for _ in 0..ATTEMPTS {
            let there = self.state.remote.get(&item.key).cloned();
            match (
                decide(self.known(item), here.as_ref(), there.as_ref()),
                &here,
                there,
            ) {
                (Verdict::Same, Some(here), Some(there)) => {
                    return self.agree(item, &there, &here.data);
                }
                (Verdict::Upload { .. }, Some(here), there) => {
                    if self.upload(item, here, there.as_ref())? {
                        return Ok(());
                    }
                }
                (Verdict::Download { conflict }, _, Some(there)) => {
                    return self.download(item, &there, conflict);
                }
                (Verdict::Remove, ..) => return self.remove(item),
                _ => return Ok(()),
            }
        }
        Err(Error::Failed(409).into())
    }

    /// What we know about a file. It may have moved since.
    fn known(&self, item: &Item) -> Option<&Common> {
        let known = self.state.saves.get(&item.key);
        known.filter(|k| k.path == item.path)
    }

    /// Reads a save. `None` if there is nothing to do: neither side has changed since the
    /// last time, or the file is something else.
    fn look(&self, item: &Item) -> Result<Option<Option<Progress>>, Failure> {
        if self.state.is_settled(item) {
            return Ok(None);
        }
        let len = match fs::metadata(&item.path) {
            Ok(file) => file.len(),
            Err(error) if error.kind() == io::ErrorKind::NotFound => 0,
            Err(error) => return Err(error.into()),
        };
        if !item.format.fits(len) {
            log::warn!("{} has {len} bytes: not a save", item.path.display());
            return Ok(None);
        }
        Ok(Some(if len > 0 { self.read(item)? } else { None }))
    }

    /// `None` if nothing was ever saved: that must not replace any progress.
    fn read(&self, item: &Item) -> Result<Option<Progress>, Failure> {
        let data = fs::read(&item.path)?;
        if data.len() > MAX_SAVE {
            return Err(io::Error::new(io::ErrorKind::FileTooLarge, "not a DS save").into());
        }
        let data = item.format.decode(data)?;
        if is_blank(&data) {
            return Ok(None);
        }
        let modified = modified(&item.path).max(item.played.unwrap_or(0));
        Ok(Some(Progress {
            hash: hash(&data),
            modified: modified.saturating_add_signed(self.ahead),
            data,
        }))
    }

    /// Returns false if another device was faster.
    fn upload(
        &mut self,
        item: &Item,
        here: &Progress,
        there: Option<&Save>,
    ) -> Result<bool, Failure> {
        let key = &item.key;
        // The first time, the server cannot know it yet.
        let is_first = there.is_none_or(Save::is_deletion);
        let name = self.names.get(key).unwrap_or_default().to_owned();
        let about = Upload {
            // It is newer than what it replaces, even if a clock is wrong.
            modified: here.modified.max(there.map_or(0, |t| t.modified)),
            hash: here.hash.clone(),
            title: item.title.clone(),
            name: (is_first && !name.is_empty()).then(|| name.clone()),
            from: 0,
        };
        let base = there.map_or(0, |t| t.revision);
        let old = self.copy(key);
        let old = old.as_ref().map(|(from, data)| (*from, &**data));
        let outcome = self.client.upload(key, base, &about, &here.data, old)?;
        let Some(done) = self.settle(key, outcome) else {
            return Ok(false);
        };
        log::info!("uploaded {key} as revision {}", done.revision);
        self.report.uploaded += 1;
        let save = Save {
            key: key.clone(),
            revision: done.revision,
            modified: done.modified,
            hash: here.hash.clone(),
            name: match there {
                _ if is_first => name.clone(),
                there => there.map_or(String::new(), |t| t.name.clone()),
            },
        };
        if is_first {
            self.names.settle(key, &name);
        }
        self.state.remote.insert(key.clone(), save.clone());
        self.agree(item, &save, &here.data)?;
        Ok(true)
    }

    fn download(&mut self, item: &Item, there: &Save, keep: bool) -> Result<(), Failure> {
        let old = self.copy(&item.key);
        let old = old.as_ref().map(|(from, data)| (*from, &**data));
        let data = self.client.download(there, old)?;
        let file = item.format.encode(data.clone(), &item.path)?;
        if keep {
            let backup = free_backup(&item.path)?;
            fs::copy(&item.path, &backup)?;
            log::info!("kept {}", backup.display());
            self.report.replaced.push(backup);
        }
        write_atomic(&item.path, &file)?;
        log::info!("downloaded {} revision {}", there.key, there.revision);
        // So that "last played" tells the truth. Not possible everywhere.
        let modified = there.modified.saturating_add_signed(-self.ahead);
        let time = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(modified);
        let file = fs::File::options().write(true).open(&item.path);
        let _ = file.and_then(|f| f.set_modified(time));
        self.report.downloaded.push(item.path.clone());
        self.agree(item, there, &data)
    }

    /// Another device has deleted the save, and here it has not changed since.
    fn remove(&mut self, item: &Item) -> Result<(), Failure> {
        slots::remove(&item.path)?;
        log::info!("{} was deleted elsewhere", item.key);
        self.report.removed.push(item.path.clone());
        self.forget(&item.key);
        Ok(())
    }

    /// The save was deleted here.
    fn send_deletion(&mut self, item: &Item) -> Result<(), Failure> {
        let key = &item.key;
        let revision = self.state.deleted.remove(key);
        let there = self.state.remote.get(key).cloned();
        let Some(there) = there.filter(|s| !s.is_deletion()) else {
            return Ok(());
        };
        // Otherwise another device has gone on with it, and it comes back.
        if revision == Some(there.revision) {
            let outcome = match self.client.delete(key, there.revision) {
                Ok(outcome) => outcome,
                Err(error) => {
                    // To be tried again the next time.
                    self.state.deleted.insert(key.clone(), there.revision);
                    return Err(error.into());
                }
            };
            if let Some(done) = self.settle(key, outcome) {
                self.report.deleted += 1;
                self.forget(key);
                let deletion = Save {
                    key: key.clone(),
                    revision: done.revision,
                    modified: done.modified,
                    hash: String::new(),
                    name: String::new(),
                };
                self.state.remote.insert(key.clone(), deletion);
                return Ok(());
            }
        }
        self.sync(item)
    }

    /// Learns from the answer to a change. `None` if another device was faster.
    fn settle(&mut self, key: &str, outcome: Outcome) -> Option<Done> {
        match outcome {
            Outcome::Done(done) => {
                self.state.follow(done.marks.clone());
                Some(done)
            }
            Outcome::Outdated(Some(newer)) => {
                self.state.remote.insert(key.to_owned(), newer);
                None
            }
            Outcome::Outdated(None) => {
                self.state.remote.remove(key);
                None
            }
        }
    }

    /// Tells the server the names that were changed here, of the saves it has.
    fn send_names(&mut self) -> Result<(), Error> {
        let news = self.names.news();
        let news = news.filter(|(key, _)| self.state.remote(key).is_some());
        let news: Vec<_> = news.map(|(k, n)| (k.to_owned(), n.to_owned())).collect();
        for (key, name) in news {
            if let Some(marks) = self.client.rename(&key, &name)? {
                self.state.follow(marks);
                self.names.settle(&key, &name);
                if let Some(save) = self.state.remote.get_mut(&key) {
                    save.name = name;
                }
            }
        }
        Ok(())
    }

    /// Both sides have this save from now on.
    fn agree(&mut self, item: &Item, there: &Save, data: &[u8]) -> Result<(), Failure> {
        let key = &item.key;
        let copy = copy_file(self.copies, key);
        let known = self.state.saves.get(key);
        if known.is_none_or(|k| k.hash != there.hash) || !copy.exists() {
            // Without it, the next time more has to travel.
            if let Err(error) = write_atomic(&copy, &compress(used(data), 1)) {
                log::warn!("{}: {error}", copy.display());
            }
        }
        let common = Common {
            path: item.path.clone(),
            stamp: Stamp::dated(&item.path)?,
            hash: there.hash.clone(),
            revision: there.revision,
            at: self.now,
        };
        self.state.saves.insert(key.clone(), common);
        Ok(())
    }

    /// The save that both had in common the last time, and its revision.
    fn copy(&self, key: &str) -> Option<(u64, Vec<u8>)> {
        let known = self.state.saves.get(key)?;
        let data = decompress(&fs::read(copy_file(self.copies, key)).ok()?)?;
        (hash(&data) == known.hash).then_some((known.revision, data))
    }

    fn forget(&mut self, key: &str) {
        self.state.saves.remove(key);
        let _ = fs::remove_file(copy_file(self.copies, key));
    }
}

/// Memory cards do not allow the colon in a key.
fn copy_file(copies: &Path, key: &str) -> PathBuf {
    copies.join(key.replace(':', "-") + ".z")
}
