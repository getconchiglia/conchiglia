//! Devices that share saves through a small server in memory.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use conchiglia_core::cloud::patch::{apply, diff};
use conchiglia_core::cloud::sync::{Difference, Item, Local, Report, State, compare, sync};
use conchiglia_core::cloud::{
    Account, CHANGES_PATH, CHEATS_PATH, Cheats, Client, Done, Download, Error, Marks, NAMES_PATH,
    News, Request, Response, SAVES_PATH, Save, Secret, Transport, Upload, VERSIONS_PATH, compress,
    decompress, hash,
};
use conchiglia_core::library::{Game, unix_seconds};
use conchiglia_core::nds::synthetic_rom;
use conchiglia_core::saves::Format;
use conchiglia_core::slots::{self, Names, Place, Slot, Slots};
use conchiglia_core::store::Stats;
use conchiglia_core::{gba, keys};
use tempfile::TempDir;

const TOKEN: &str = "abcd-efgh-2345";
const KEY: &str = "nds:AMCE-1234";
/// For [`Cloud::versions`].
const NOT_OURS: &str = "<html>";

/// Every revision of each save, and its data.
type Saves = BTreeMap<String, Vec<(Save, Vec<u8>)>>;

struct Cloud {
    saves: RefCell<Saves>,
    /// The keys that have changed, in order.
    changes: RefCell<Vec<String>>,
    games: usize,
    token: String,
    /// What it says about its versions, if it only speaks others.
    versions: Option<&'static str>,
    /// Bytes in the bodies, both ways.
    traveled: Cell<usize>,
    /// How far ahead its clock is.
    ahead: u64,
}

struct Direct<'a> {
    cloud: &'a Cloud,
    /// Changes the answers on their way.
    tampers: bool,
    /// Requests until the connection is lost.
    left: Cell<usize>,
}

impl Transport for Direct<'_> {
    fn send(&self, request: &Request) -> io::Result<Response> {
        let left = self.left.get().checked_sub(1);
        self.left.set(left.ok_or(io::ErrorKind::ConnectionReset)?);
        let [user, nonce, signature] = [0, 1, 2].map(|i| request.headers[i].1.as_str());
        let path = request.url.strip_prefix("http://server:8766").unwrap();
        let unsigned = |status, body: &str| {
            Ok(Response {
                status,
                signature: None,
                body: body.into(),
            })
        };
        if let Some(versions) = self.cloud.versions
            && (!path.starts_with("/v1/") || versions == NOT_OURS)
        {
            let found = path == VERSIONS_PATH && !versions.is_empty();
            return unsigned(if found { 200 } else { 404 }, versions);
        }
        let secret = Secret::new(&self.cloud.token);
        if user != "ada" || !secret.is_request(signature, request.method, path, nonce, request.body)
        {
            return unsigned(401, "");
        }
        let (status, mut body) = self.cloud.answer(request.method, path, request.body);
        let traveled = &self.cloud.traveled;
        traveled.set(traveled.get() + request.body.len() + body.len());
        let signature = Some(secret.sign_response(nonce, status, &body));
        if self.tampers {
            body.push(b' ');
        }
        Ok(Response {
            status,
            signature,
            body,
        })
    }
}

fn json(value: &impl serde::Serialize) -> Vec<u8> {
    serde_json::to_vec(value).unwrap()
}

impl Cloud {
    fn new(games: usize) -> Self {
        Self {
            saves: RefCell::default(),
            changes: RefCell::default(),
            games,
            token: TOKEN.into(),
            versions: None,
            traveled: Cell::new(0),
            ahead: 0,
        }
    }

    fn now(&self) -> u64 {
        unix_seconds(SystemTime::now()) + self.ahead
    }

    fn mark(&self) -> String {
        format!("m{}", self.changes.borrow().len())
    }

    fn change(&self, key: &str) -> Marks {
        let before = self.mark();
        self.changes.borrow_mut().push(key.to_owned());
        Marks {
            before,
            mark: self.mark(),
        }
    }

    fn news(&self, mark: &str) -> News {
        let saves = self.saves.borrow();
        let changes = self.changes.borrow();
        let since = mark.strip_prefix('m').and_then(|n| n.parse().ok());
        let since: Option<BTreeSet<&String>> =
            since.and_then(|n: usize| Some(changes.get(n..)?.iter().collect()));
        let all = since.is_none();
        let last = |key: &String| match saves.get(key) {
            Some(revisions) => revisions.last().unwrap().0.clone(),
            None => Save {
                key: key.clone(),
                revision: 0,
                modified: 0,
                hash: String::new(),
                name: String::new(),
            },
        };
        News {
            now: self.now(),
            mark: self.mark(),
            all,
            saves: match since {
                Some(keys) => keys.into_iter().map(last).collect(),
                None => saves.keys().map(last).collect(),
            },
        }
    }

    fn answer(&self, method: &str, path: &str, body: &[u8]) -> (u16, Vec<u8>) {
        if let Some(mark) = path.strip_prefix(CHANGES_PATH) {
            return (200, compress(&json(&self.news(&mark[1..])), 6));
        }
        if path == "/v1/saves" {
            return (200, b"{}".to_vec());
        }
        if let Some(game) = path.strip_prefix(CHEATS_PATH) {
            return match game {
                "/ABCE-1A2B3C4D" => (200, compress(b"section", 6)),
                "/ABCE-00000000" => (503, Vec::new()),
                "/ABCE-00000001" => (500, Vec::new()),
                _ => (404, Vec::new()),
            };
        }
        let now = self.now();
        let mut saves = self.saves.borrow_mut();
        if let Some(key) = path.strip_prefix(NAMES_PATH) {
            let Some(revisions) = saves.get_mut(&key[1..]) else {
                return (404, Vec::new());
            };
            revisions.last_mut().unwrap().0.name = String::from_utf8(body.to_vec()).unwrap();
            return (200, json(&self.change(&key[1..])));
        }
        let place = path.strip_prefix(SAVES_PATH).unwrap();
        let parts: Vec<_> = place[1..].split('/').collect();
        let key = parts[0].to_owned();
        let revision: u64 = parts[1].parse().unwrap();
        let games = saves.len();
        let revisions = saves.entry(key.clone()).or_default();
        let find = |wanted: u64| {
            let found = revisions.iter().find(|(s, _)| s.revision == wanted);
            found.map(|(_, data)| data.clone())
        };
        if method == "GET" {
            let from: u64 = parts[2].parse().unwrap();
            let data = find(revision).unwrap();
            let old = find(from);
            let mut answer = json(&Download {
                from: old.as_ref().map_or(0, |_| from),
            });
            answer.push(b'\n');
            answer.extend(match old {
                Some(old) => compress(&diff(&old, &data), 6),
                None => compress(&data, 6),
            });
            return (200, answer);
        }
        let last = revisions.last().map(|(s, _)| s.clone());
        if last.as_ref().map_or(0, |s| s.revision) != revision {
            return (409, json(&last));
        }
        let mut save = Save {
            key: key.clone(),
            revision: revision + 1,
            modified: now,
            hash: String::new(),
            name: String::new(),
        };
        let mut data = Vec::new();
        if method == "PUT" {
            if last.is_none() && games == self.games {
                saves.remove(&key);
                return (507, Vec::new());
            }
            let end = body.iter().position(|b| *b == b'\n').unwrap();
            let about: Upload = serde_json::from_slice(&body[..end]).unwrap();
            data = decompress(&body[end + 1..]).unwrap();
            if about.from > 0 {
                let Some(old) = find(about.from) else {
                    return (410, Vec::new());
                };
                data = apply(&old, &data).unwrap();
            }
            if hash(&data) != about.hash {
                return (400, Vec::new());
            }
            assert_eq!(about.title, "Title");
            save.modified = about.modified.min(now);
            save.hash = about.hash;
            let name = about.name.or(last.map(|s| s.name));
            save.name = name.unwrap_or_default();
        }
        let done = Done {
            revision: save.revision,
            modified: save.modified,
            marks: self.change(&key),
        };
        revisions.push((save, data));
        let excess = revisions.len().saturating_sub(3);
        revisions.drain(..excess);
        (200, json(&done))
    }

    /// Removes a save as the web page does.
    fn remove(&self, key: &str) {
        self.saves.borrow_mut().remove(key);
        self.change(key);
    }

    fn device(&self) -> Device<'_> {
        Device {
            cloud: self,
            folder: tempfile::tempdir().unwrap(),
            state: State::default(),
            names: Names::default(),
            token: self.token.clone(),
            played: None,
            format: Format::Plain,
            tampers: false,
            requests: usize::MAX,
        }
    }
}

struct Device<'a> {
    cloud: &'a Cloud,
    folder: TempDir,
    state: State,
    names: Names,
    token: String,
    played: Option<u64>,
    format: Format,
    tampers: bool,
    requests: usize,
}

impl Device<'_> {
    fn path(&self, name: &str) -> PathBuf {
        self.folder.path().join("saves").join(name)
    }

    /// A save written so many seconds ago.
    fn write(&self, data: &[u8], ago: u64) {
        let path = self.path("game.sav");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, data).unwrap();
        let time = SystemTime::now() - Duration::from_secs(ago);
        let file = fs::File::options().write(true).open(path).unwrap();
        file.set_modified(time).unwrap();
    }

    fn read(&self) -> Vec<u8> {
        fs::read(self.path("game.sav")).unwrap()
    }

    fn files(&self) -> usize {
        fs::read_dir(self.path("")).unwrap().count()
    }

    fn with<R>(&mut self, work: impl FnOnce(&Client<Direct>, Local) -> R) -> R {
        let account = Account {
            enabled: true,
            server: "server".into(),
            user: "Ada".into(),
            token: self.token.clone(),
        };
        let transport = Direct {
            cloud: self.cloud,
            tampers: self.tampers,
            left: Cell::new(self.requests),
        };
        let local = Local {
            state: &mut self.state,
            names: &mut self.names,
            copies: &self.folder.path().join("cloud"),
        };
        work(&Client::new(&account, transport), local)
    }

    fn sync_all(&mut self, items: Vec<Item>) -> Report {
        self.with(|client, local| sync(client, local, |_, _| items, |_, _| true))
    }

    fn item(&self) -> Item {
        Item {
            key: KEY.into(),
            title: "Title".into(),
            path: self.path("game.sav"),
            played: self.played,
            format: self.format,
        }
    }

    fn sync(&mut self) -> Report {
        let item = self.item();
        self.sync_all(vec![item])
    }

    fn compare(&mut self) -> Option<Difference> {
        let item = self.item();
        self.with(|client, local| compare(client, local, &item))
            .unwrap()
    }

    /// Deletes the save as the user does.
    fn delete(&mut self) {
        fs::remove_file(self.path("game.sav")).unwrap();
        self.state.delete(KEY);
    }

    /// Bytes that a synchronization makes travel.
    fn cost(&mut self) -> usize {
        self.cloud.traveled.set(0);
        assert!(self.sync().is_complete());
        self.cloud.traveled.get()
    }

    /// How many were uploaded, downloaded, and replaced with a backup.
    fn counts(&mut self) -> (usize, usize, usize) {
        let report = self.sync();
        assert!(report.is_complete(), "{report:?}");
        let (down, replaced) = (report.downloaded.len(), report.replaced.len());
        (report.uploaded, down, replaced)
    }
}

fn padded(start: &[u8], len: usize) -> Vec<u8> {
    let mut data = start.to_vec();
    data.resize(len, 0xFF);
    data
}

#[test]
fn a_save_goes_back_and_forth() {
    let cloud = Cloud::new(200);
    let (mut a, mut b) = (cloud.device(), cloud.device());
    a.write(b"one", 500);
    assert_eq!(a.counts(), (1, 0, 0));
    assert_eq!(a.counts(), (0, 0, 0));
    assert_eq!(b.counts(), (0, 1, 0));
    assert_eq!(b.read(), b"one");
    // The date comes along.
    let date = fs::metadata(b.path("game.sav")).unwrap().modified();
    let age = date.unwrap().elapsed().unwrap().as_secs();
    assert!((499..=502).contains(&age), "{age}");

    // Only one has changed: it wins even if its date is older.
    b.write(b"two", 9000);
    assert_eq!(b.counts(), (1, 0, 0));
    assert_eq!(a.counts(), (0, 1, 0));
    assert_eq!(a.read(), b"two");
    assert_eq!(a.files(), 1, "the old one is on the server");
}

#[test]
fn the_most_recent_wins_and_the_other_is_kept() {
    let cloud = Cloud::new(200);
    let (mut a, mut b) = (cloud.device(), cloud.device());
    a.write(b"start", 5000);
    a.sync();
    b.sync();

    a.write(b"older", 300);
    b.write(b"newer", 100);
    assert_eq!(a.counts(), (1, 0, 0));
    assert_eq!(b.counts(), (1, 0, 0));
    assert_eq!(a.counts(), (0, 1, 0));
    assert_eq!(a.read(), b"newer");

    a.write(b"newest", 10);
    b.write(b"late", 50);
    assert_eq!(a.counts(), (1, 0, 0));
    assert_eq!(b.counts(), (0, 1, 1));
    assert_eq!(b.read(), b"newest");
    assert_eq!(fs::read(b.path("game.sav.bak")).unwrap(), b"late");
    // A backup is never overwritten.
    a.write(b"5", 1);
    b.write(b"4", 5);
    a.sync();
    assert_eq!(b.counts(), (0, 1, 1));
    assert_eq!(fs::read(b.path("game.sav.bak")).unwrap(), b"late");
    assert_eq!(fs::read(b.path("game.sav.bak2")).unwrap(), b"4");
}

#[test]
fn notices_progress_without_a_new_date() {
    let cloud = Cloud::new(200);
    let mut console = cloud.device();
    console.write(b"one", 5000);
    console.sync();
    // nds-bootstrap leaves the date alone.
    let path = console.path("game.sav");
    let date = fs::metadata(&path).unwrap().modified().unwrap();
    fs::write(&path, "two").unwrap();
    let file = fs::File::options().write(true).open(&path).unwrap();
    file.set_modified(date).unwrap();
    assert_eq!(console.counts(), (0, 0, 0));
    let now = unix_seconds(SystemTime::now());
    console.played = Some(now);
    assert_eq!(console.counts(), (1, 0, 0));

    // And in a conflict it counts as played then, not as dated.
    let mut other = cloud.device();
    other.write(b"other", 3000);
    assert_eq!(other.counts(), (0, 1, 1));
    assert_eq!(other.read(), padded(b"two", 5));
}

#[test]
fn an_empty_save_replaces_nothing() {
    let cloud = Cloud::new(200);
    let (mut a, mut b) = (cloud.device(), cloud.device());
    a.write(&[0xFF; 512], 0);
    assert_eq!(a.counts(), (0, 0, 0));
    b.write(b"progress", 90_000);
    b.sync();
    assert_eq!(a.counts(), (0, 1, 0));
    // As large as it was, which is what the program here expects.
    assert_eq!(a.read(), padded(b"progress", 512));
    // The other way round, the padding is no change.
    assert_eq!(b.counts(), (0, 0, 0));
    a.write(&padded(b"progress", 1024), 0);
    assert_eq!(a.counts(), (0, 0, 0));
    // A deleted save comes back.
    fs::remove_file(a.path("game.sav")).unwrap();
    assert_eq!(a.counts(), (0, 1, 0));
}

#[test]
fn copies_of_a_game_share_the_most_recent_save() {
    let cloud = Cloud::new(200);
    let mut a = cloud.device();
    a.write(b"new", 10);
    let old = a.path("copy.sav");
    fs::write(&old, "old").unwrap();
    let time = SystemTime::now() - Duration::from_secs(1000);
    let file = fs::File::options().write(true).open(&old).unwrap();
    file.set_modified(time).unwrap();
    let item = |path| Item {
        key: "nds:AMCE-1234".into(),
        title: "Title".into(),
        path,
        played: None,
        format: Format::Plain,
    };
    let items = vec![item(old.clone()), item(a.path("game.sav"))];
    assert_eq!(a.sync_all(items).uploaded, 1);
    assert_eq!(fs::read(&old).unwrap(), b"old");
    // Alone, it gets the progress of the other rather than replacing it.
    let report = a.sync_all(vec![item(old.clone())]);
    assert_eq!((report.uploaded, report.replaced.len()), (0, 1));
    assert_eq!(fs::read(&old).unwrap(), b"new");
}

#[test]
fn only_the_user_gets_in() {
    let cloud = Cloud::new(200);
    let mut a = cloud.device();
    a.write(b"one", 0);
    a.token = "wrong".into();
    assert!(matches!(a.sync().error, Some(Error::Denied)));
    a.token = cloud.token.to_uppercase().replace('-', " ");
    a.tampers = true;
    assert!(matches!(a.sync().error, Some(Error::Untrusted)));
    a.tampers = false;
    assert_eq!(a.counts(), (1, 0, 0));
}

#[test]
fn survives_a_lost_connection() {
    let cloud = Cloud::new(200);
    let (mut a, mut b) = (cloud.device(), cloud.device());
    a.write(b"one", 100);
    a.sync();
    b.requests = 1;
    let report = b.sync();
    assert!(matches!(report.error, Some(Error::Unreachable(_))));
    assert!(!b.path("game.sav").exists());
    b.requests = usize::MAX;
    assert_eq!(b.counts(), (0, 1, 0));
}

#[test]
fn a_full_server_still_shares_the_games_it_has() {
    let cloud = Cloud::new(1);
    let mut a = cloud.device();
    a.write(b"one", 100);
    a.sync();
    a.write(b"two", 0);
    let item = |name: &str| Item {
        key: format!("nds:{name}"),
        title: "Title".into(),
        path: a.path(&format!("{name}.sav")),
        played: None,
        format: Format::Plain,
    };
    let mut items = vec![item("NEW1"), item("NEW2")];
    for new in &items {
        fs::write(&new.path, "new").unwrap();
    }
    items.push(Item {
        key: "nds:AMCE-1234".into(),
        title: "Title".into(),
        path: a.path("game.sav"),
        played: None,
        format: Format::Plain,
    });
    let report = a.sync_all(items);
    assert!(matches!(report.error, Some(Error::Full)));
    assert_eq!(report.uploaded, 1);
    let mut b = cloud.device();
    assert_eq!(b.counts(), (0, 1, 0));
    assert_eq!(b.read(), b"two");
}

#[test]
fn forgets_what_it_knew_about_another_account() {
    let cloud = Cloud::new(200);
    let mut a = cloud.device();
    a.write(b"one", 0);
    a.sync();
    let elsewhere = Cloud::new(200);
    let mut moved = elsewhere.device();
    moved.folder = std::mem::replace(&mut a.folder, tempfile::tempdir().unwrap());
    moved.state = a.state.clone();
    // The same address, so only the missing save tells.
    assert_eq!(moved.counts(), (1, 0, 0));
}

#[test]
fn notices_that_a_save_was_deleted_on_the_server() {
    let cloud = Cloud::new(200);
    let (mut a, mut b) = (cloud.device(), cloud.device());
    a.write(b"one", 100);
    a.sync();
    cloud.remove(KEY);
    // Revision 1 again, but of something else.
    b.write(b"two", 10);
    b.sync();
    assert_eq!(a.counts(), (0, 1, 0));
    assert_eq!(a.read(), b"two");
}

/// A save like those of real games: hard to compress, and with a few changes each time.
fn progress(steps: usize) -> Vec<u8> {
    let mut random = 1_u32;
    let mut next = || {
        random ^= random << 13;
        random ^= random >> 17;
        random ^= random << 5;
        random as u8
    };
    let mut data: Vec<u8> = (0..200_000).map(|_| next()).collect();
    for step in 0..steps {
        data[step * 30_000..][..50].fill(step as u8);
    }
    padded(&data, 512 * 1024)
}

#[test]
fn only_the_difference_travels() {
    let cloud = Cloud::new(200);
    let (mut a, mut b) = (cloud.device(), cloud.device());
    a.write(&progress(0), 500);
    let whole = a.cost();
    assert!(whole > 100_000);
    assert!(b.cost() > 100_000);
    // Nothing new.
    assert!(a.cost() < 100 && b.cost() < 100);

    a.write(&progress(1), 400);
    assert!(a.cost() < 500);
    assert!(b.cost() < 500);
    assert!(b.read() == progress(1));
    // Several changes at once.
    for steps in 2..4 {
        b.write(&progress(steps), 400 - steps as u64);
        b.sync();
    }
    assert!(a.cost() < 700);
    assert!(a.read() == progress(3));

    // The server has forgotten the revision they had in common.
    for steps in 4..7 {
        b.write(&progress(steps), 300 - steps as u64);
        b.sync();
    }
    assert!(a.cost() > 100_000);
    assert!(a.read() == progress(6));
    // Without the copies, or with a wrong one, it only takes longer.
    a.write(&progress(5), 200);
    for copy in fs::read_dir(a.folder.path().join("cloud")).unwrap() {
        fs::write(copy.unwrap().path(), compress(b"wrong", 1)).unwrap();
    }
    assert!(a.cost() > 100_000);
    assert!(b.cost() < 700);
    assert!(b.read() == progress(5));
}

#[test]
fn a_save_that_is_not_the_one_it_should_be_is_sent_whole() {
    let cloud = Cloud::new(200);
    let (mut a, mut b) = (cloud.device(), cloud.device());
    a.write(&progress(0), 500);
    a.sync();
    b.sync();
    // The same revision, but of something else.
    cloud.saves.borrow_mut().get_mut(KEY).unwrap()[0].1 = progress(3);
    a.write(&progress(1), 400);
    assert_eq!(a.counts(), (1, 0, 0));
    assert_eq!(b.counts(), (0, 1, 0));
    assert!(b.read() == progress(1));
}

#[test]
fn compares_without_changing_anything() {
    let cloud = Cloud::new(200);
    let (mut a, mut b) = (cloud.device(), cloud.device());
    assert_eq!(a.compare(), None);
    a.write(b"one", 500);
    let here = a.compare().unwrap();
    assert!(here.is_newer_here && !here.is_conflict && here.there.is_none());
    a.sync();
    assert_eq!(a.compare(), None);
    let there = b.compare().unwrap();
    assert!(!there.is_newer_here && there.here.is_none());
    assert!(!b.path("game.sav").exists());
    b.sync();

    a.write(b"two", 300);
    a.sync();
    let there = b.compare().unwrap();
    assert!(!there.is_newer_here && !there.is_conflict);
    assert!(there.here < there.there);
    b.write(b"three", 100);
    let both = b.compare().unwrap();
    assert!(both.is_newer_here && both.is_conflict);
    assert_eq!(b.read(), b"three");
    assert_eq!(b.counts(), (1, 0, 0));
    // The same progress on both is no difference, even if it is not known yet.
    a.write(b"three", 50);
    assert_eq!(a.compare(), None);
    assert_eq!(a.counts(), (0, 0, 0));
}

#[test]
fn a_deleted_save_is_deleted_everywhere() {
    let cloud = Cloud::new(200);
    let (mut a, mut b) = (cloud.device(), cloud.device());
    a.write(b"one", 500);
    a.sync();
    b.sync();
    a.delete();
    assert!(a.state.remote(KEY).is_none());
    assert_eq!(a.compare(), None, "that is what the user wants");
    // Until the server hears about it.
    a.requests = 1;
    assert!(a.sync().error.is_some());
    a.requests = usize::MAX;
    assert_eq!(a.sync().deleted, 1);
    assert_eq!(a.counts(), (0, 0, 0));

    let gone = b.compare().unwrap();
    assert!(!gone.is_newer_here && gone.there.is_none());
    let report = b.sync();
    assert_eq!((report.removed.len(), report.received()), (1, 1));
    assert!(!b.path("game.sav").exists());
    assert_eq!(fs::read(b.path("game.sav.bak")).unwrap(), b"one");
    assert_eq!(b.counts(), (0, 0, 0));

    // The slot can be used again.
    b.write(b"anew", 5);
    assert_eq!(b.counts(), (1, 0, 0));
    assert_eq!(a.counts(), (0, 1, 0));
    assert_eq!(a.read(), b"anew");
}

#[test]
fn a_deletion_never_wins_over_progress() {
    let cloud = Cloud::new(200);
    let (mut a, mut b) = (cloud.device(), cloud.device());
    a.write(b"one", 5000);
    a.sync();
    b.sync();
    // Progress that the server has not got yet.
    b.write(b"two", 3000);
    a.delete();
    a.sync();
    assert_eq!(b.counts(), (1, 0, 0));
    assert_eq!(a.counts(), (0, 1, 0));

    // Or that the one who deletes has not seen.
    b.write(b"three", 1000);
    b.sync();
    a.delete();
    assert_eq!(a.counts(), (0, 1, 0));
    assert_eq!(a.read(), b"three");
}

#[test]
fn names_are_shared() {
    let cloud = Cloud::new(200);
    let (mut a, mut b) = (cloud.device(), cloud.device());
    // Before there is a save, it has to wait.
    a.names.set(KEY, "First run");
    a.sync();
    a.write(b"one", 500);
    a.sync();
    b.sync();
    assert_eq!(b.names.get(KEY), Some("First run"));
    // Nothing else is sent.
    b.names.set(KEY, "Città");
    assert!(b.cost() < 200);
    assert!(b.cost() < 100, "its own change is no news");
    a.compare();
    assert_eq!(a.names.get(KEY), Some("Città"));
    // The last one wins, and it stays with new progress.
    a.names.set(KEY, "");
    b.write(b"two", 100);
    b.sync();
    a.sync();
    b.sync();
    assert_eq!((a.names.get(KEY), b.names.get(KEY)), (None, None));
    // Removed on the page: it goes back with its name.
    a.names.set(KEY, "Again");
    a.sync();
    cloud.remove(KEY);
    assert_eq!(a.counts(), (1, 0, 0));
    b.sync();
    assert_eq!(b.names.get(KEY), Some("Again"));
}

/// A device with a game, and what the user sees of its slots.
fn with_game<'a>(cloud: &'a Cloud) -> Device<'a> {
    let device = cloud.device();
    fs::create_dir_all(device.path("saves")).unwrap();
    let rom = synthetic_rom("T", "AMCE", "Title", 0);
    fs::write(device.path("game.nds"), rom).unwrap();
    device
}

fn place(device: &Device) -> Place {
    Place {
        first: device.path("game.sav"),
        format: Format::Plain,
    }
}

fn slots_of(device: &Device) -> Vec<Slot> {
    let game = Game::load(device.path("game.nds")).unwrap();
    let known = Slots {
        names: &device.names,
        state: &device.state,
        stats: &Stats::default(),
    };
    known.list(&game, &place(device), 0)
}

/// How many saves were sent and received.
fn share_slots(device: &mut Device) -> (usize, usize) {
    let game = Game::load(device.path("game.nds")).unwrap();
    let (place, stats) = (place(device), Stats::default());
    let items = |state: &State, names: &Names| {
        let stats = &stats;
        let known = Slots {
            names,
            state,
            stats,
        };
        known.items(&game, &place, 0)
    };
    let report = device.with(|client, local| sync(client, local, items, |_, _| true));
    assert!(report.is_complete(), "{report:?}");
    (report.sent(), report.received())
}

#[test]
fn slots_are_shared_one_by_one() {
    let mut cloud = Cloud::new(200);
    // One of the clocks is wrong, or shows the time of another place.
    cloud.ahead = 3600;
    let (mut a, mut b) = (with_game(&cloud), with_game(&cloud));
    a.write(b"one", 500);
    let second = slots::file(&a.path("game.nds"), 2).unwrap();
    fs::write(second, b"two").unwrap();
    let key = slots_of(&a)[1].key.clone();
    a.names.set(&key, "Second");
    let slots = slots_of(&a);
    assert!(slots.iter().all(|s| s.there.is_none() && !s.is_shared));
    assert_eq!(share_slots(&mut a), (2, 0));
    assert_eq!(share_slots(&mut b), (0, 2));
    for slots in [slots_of(&a), slots_of(&b)] {
        let name = slots[1].name.as_deref();
        assert_eq!((slots.len(), slots[1].number, name), (2, 2, Some("Second")));
        assert!(slots.iter().all(|s| s.is_shared && s.here == s.there));
        let ago = unix_seconds(SystemTime::now()) - slots[0].there.unwrap();
        assert!((499..=502).contains(&ago), "{ago}");
    }

    // Deleting one here deletes it there, and nothing else.
    slots::delete(&slots_of(&a)[1], &mut a.names, &mut a.state).unwrap();
    assert_eq!(slots_of(&a).len(), 1);
    assert_eq!(share_slots(&mut a), (1, 0));
    assert_eq!(share_slots(&mut b), (0, 1));
    let left = slots_of(&b);
    assert_eq!((left.len(), left[0].is_shared), (1, true));
    for device in [&mut a, &mut b] {
        assert_eq!(share_slots(device), (0, 0));
    }
}

/// One of them has an emulator, the other uses the hardware of the console.
#[test]
fn every_program_can_read_a_shared_gba_save() {
    let cloud = Cloud::new(200);
    let (mut a, mut b) = (cloud.device(), cloud.device());
    (a.format, b.format) = (Format::Emulator, Format::Hardware);
    let clock = [7; 16];
    a.write(&[b"12345678 one", &[0xFF; 500][..], &clock].concat(), 500);
    assert_eq!(a.counts(), (1, 0, 0));
    assert_eq!(b.counts(), (0, 1, 0));
    // Large enough for every EEPROM.
    assert_eq!(b.read(), padded(b"87654321\xFF\xFF\xFF\xFFeno ", 8192));
    assert_eq!((a.counts(), b.counts()), ((0, 0, 0), (0, 0, 0)));

    b.write(&padded(b"87654321\xFF\xFF\xFF\xFFowt ", 8192), 400);
    assert_eq!(b.counts(), (1, 0, 0));
    assert_eq!(a.counts(), (0, 1, 0));
    // It keeps its own size and clock.
    let wanted = [&padded(b"12345678 two", 512)[..], &clock].concat();
    assert_eq!(a.read(), wanted);
    assert_eq!((a.counts(), b.counts()), ((0, 0, 0), (0, 0, 0)));
    assert_eq!(cloud.saves.borrow()[KEY].len(), 2);
}

#[test]
fn notices_progress_that_has_no_date() {
    let cloud = Cloud::new(200);
    let (mut a, mut b) = (cloud.device(), cloud.device());
    (a.format, b.format) = (Format::Emulator, Format::Hardware);
    let day = 24 * 3600;
    b.write(&[1; 32768], 900 * day);
    assert_eq!((b.counts(), a.counts()), ((1, 0, 0), (0, 1, 0)));
    // As long, and with the same date as before.
    let date = fs::metadata(b.path("game.sav"))
        .unwrap()
        .modified()
        .unwrap();
    fs::write(b.path("game.sav"), [2; 32768]).unwrap();
    let file = fs::File::options().write(true).open(b.path("game.sav"));
    file.unwrap().set_modified(date).unwrap();
    assert_eq!((b.counts(), a.counts()), ((1, 0, 0), (0, 1, 0)));
    assert_eq!(a.read(), [2; 32768]);

    // Both have changed. It was played after the other one was saved.
    a.write(&[3; 32768], 100);
    assert_eq!(a.counts(), (1, 0, 0));
    b.write(&[4; 32768], 900 * day);
    b.played = Some(unix_seconds(SystemTime::now()) - 50);
    let difference = b.compare().unwrap();
    assert!(difference.is_newer_here && difference.is_conflict);
    assert_eq!(difference.here, b.played);
    assert_eq!(b.counts(), (1, 0, 0));
    assert_eq!(a.counts(), (0, 1, 0));
    assert_eq!(a.read(), [4; 32768]);
}

#[test]
fn leaves_alone_what_is_not_clearly_the_save_of_a_game() {
    let cloud = Cloud::new(200);
    let (mut a, mut b) = (cloud.device(), cloud.device());
    (a.format, b.format) = (Format::Emulator, Format::Emulator);
    a.write(&[1; 1000], 10);
    assert_eq!(a.counts(), (0, 0, 0));
    assert_eq!(a.compare(), None);
    b.write(&[2; 512], 10);
    assert_eq!((b.counts(), a.counts()), ((1, 0, 0), (0, 0, 0)));
    assert_eq!(a.read(), [1; 1000], "nor is it replaced");

    // Two games with the same file.
    let other = Item {
        key: "nds:AMCE-5678".into(),
        ..b.item()
    };
    b.write(&[3; 512], 0);
    let items = vec![b.item(), other];
    let report = b.sync_all(items);
    assert!(report.is_complete() && report.sent() + report.received() == 0);
    assert_eq!(b.counts(), (1, 0, 0));
}

#[test]
fn knows_which_games_to_recognize() {
    let cloud = Cloud::new(200);
    let mut a = cloud.device();
    a.format = Format::Emulator;
    let game = |name: &str, code: &str| {
        let path = a.path(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, gba::synthetic_rom("T", code)).unwrap();
        Game::load(path).unwrap()
    };
    let games = [
        game("a.gba", "ABCE"),
        game("b.gba", "ABCD"),
        game("c.gba", ""),
    ];
    let needed = |a: &Device| games.each_ref().map(|g| keys::is_needed(g, &a.state));
    assert_eq!(needed(&a), [false; 3]);
    let item = |a: &Device, key: &str, name: &str| Item {
        key: key.into(),
        path: a.path(name),
        ..a.item()
    };
    for (key, wanted) in [
        ("gba:ABCE-12345678.3", [true, false, false]),
        ("gba:12345678", [true, false, true]),
    ] {
        let save = item(&a, key, &key.replace(':', "-"));
        fs::write(&save.path, [1; 512]).unwrap();
        assert_eq!(a.sync_all(vec![save]).uploaded, 1);
        assert_eq!(needed(&a), wanted);
    }
    // One of its own is enough, but not that of another program.
    fs::write(a.path("b.ss1"), "x").unwrap();
    assert!(!keys::is_needed(
        &Game::load(a.path("b.gba")).unwrap(),
        &a.state
    ));
    fs::write(a.path("b.sav"), "x").unwrap();
    let mut game = Game::load(a.path("b.gba")).unwrap();
    assert!(keys::is_needed(&game, &a.state));
    game.shared_key = Some("gba:ABCD-12345678".into());
    assert!(!keys::is_needed(&game, &a.state));
}

#[test]
fn tells_which_side_is_too_old() {
    let error = |versions, token: &str| {
        let mut cloud = Cloud::new(200);
        cloud.versions = Some(versions);
        let mut a = cloud.device();
        a.token = token.into();
        a.write(b"one", 0);
        let error = a.sync().error.unwrap();
        assert_eq!(a.read(), b"one");
        error
    };
    let newer = r#"{"server":"conchiglia-cloud","oldest":3,"newest":4,"more":1}"#;
    let older = r#"{"server":"conchiglia-cloud","oldest":0,"newest":1}"#;
    let other = r#"{"server":"something else","oldest":0,"newest":1}"#;
    assert!(matches!(error(newer, "wrong"), Error::OldClient));
    assert!(matches!(error(older, "wrong"), Error::OldServer));
    // From before servers told.
    assert!(matches!(error("", TOKEN), Error::OldServer));
    assert!(matches!(error("", "wrong"), Error::Denied));
    assert!(matches!(error(other, "wrong"), Error::Denied));
    assert!(matches!(error(NOT_OURS, TOKEN), Error::Untrusted));
}

#[test]
fn asks_for_the_cheats_of_a_game() {
    let ask = |cloud: &Cloud, game: &str, tampers| {
        let account = Account {
            enabled: true,
            server: "server".into(),
            user: "ada".into(),
            token: TOKEN.into(),
        };
        let left = Cell::new(9);
        Client::new(
            &account,
            Direct {
                cloud,
                tampers,
                left,
            },
        )
        .cheats(game)
    };
    let mut cloud = Cloud::new(200);
    let found = Cheats::Found(b"section".to_vec());
    assert_eq!(ask(&cloud, "ABCE-1A2B3C4D", false).unwrap(), found);
    assert_eq!(ask(&cloud, "ABCD-1A2B3C4D", false).unwrap(), Cheats::None);
    let without = ask(&cloud, "ABCE-00000000", false).unwrap();
    assert_eq!(without, Cheats::NoDatabase);
    let failed = ask(&cloud, "ABCE-00000001", false);
    assert!(matches!(failed, Err(Error::Failed(500))));
    let tampered = ask(&cloud, "ABCE-1A2B3C4D", true);
    assert!(matches!(tampered, Err(Error::Untrusted)));

    // A server that can share the saves may still be too old for this.
    cloud.versions = Some(r#"{"server":"conchiglia-cloud","oldest":1,"newest":2}"#);
    let refused = ask(&cloud, "ABCE-1A2B3C4D", false);
    assert!(matches!(refused, Err(Error::OldServer)));
    let mut a = cloud.device();
    assert!(
        matches!(a.sync().error, Some(Error::Untrusted)),
        "its version is fine"
    );
}
