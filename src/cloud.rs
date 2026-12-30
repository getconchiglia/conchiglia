//! The save slots of the games, and sharing them in the background through the server the
//! user has chosen. What goes where is decided in [`conchiglia_core::cloud::sync`].

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::thread;
use std::time::Duration;

pub use conchiglia_core::cloud::sync::Difference;
use conchiglia_core::cloud::sync::{self, Item, Local, Report, State};
pub use conchiglia_core::cloud::{Account, Error};
use conchiglia_core::cloud::{Client, MAX_BODY, Request, Response, SIGNATURE_HEADER, Transport};
use conchiglia_core::keys::Unread;
use conchiglia_core::saves::Format;
use conchiglia_core::slots::{self, Names, Place, Slot, Slots};

use crate::library::{Game, has_twin};
use crate::recognition::{Keys, Reading, Watch, is_needed};
use crate::store::{self, Stats};

/// Where the saves of a game are. `None` for DS homebrew, whose keys mean little, for
/// `.dsv` files, which only DeSmuME understands, and where it is not clear whose they are.
pub fn place(game: &Game) -> Option<Place> {
    let is_known = if game.is_gba() {
        !has_twin(game)
    } else {
        game.info.is_game()
    };
    let is_raw = |e: &std::ffi::OsStr| e.eq_ignore_ascii_case("sav");
    let first = match &game.save {
        None => game.path.with_extension("sav"),
        Some(save) if save.path.extension().is_some_and(is_raw) => save.path.clone(),
        Some(_) => return None,
    };
    let format = if game.is_gba() {
        Format::Emulator
    } else {
        Format::Plain
    };
    is_known.then_some(Place { first, format })
}

/// Whether a save is that of a game, going by where it is.
pub fn is_beside(save: &Path, rom: &Path) -> bool {
    let (folder, wanted) = (save.parent(), rom.parent());
    save.file_stem() == rom.file_stem()
        && (folder == wanted || folder.and_then(Path::parent) == wanted)
}

/// What we know about the slots.
#[derive(Clone, Default, PartialEq)]
pub struct Shared {
    pub names: Names,
    pub state: State,
}

impl Shared {
    const NAMES: &str = "slots.json";
    const STATE: &str = "cloud.json";

    pub fn load(folder: &Path) -> Self {
        Self {
            names: store::load(&folder.join(Self::NAMES)),
            state: store::load(&folder.join(Self::STATE)),
        }
    }

    /// Writes what is not as it was `before`.
    pub fn save(&self, folder: &Path, before: &Self) {
        let mut result = Ok(());
        if self.names != before.names {
            result = store::save(&folder.join(Self::NAMES), &self.names);
        }
        if self.state != before.state {
            // Without it, the next time there only is more to compare.
            result = result.and(store::save(&folder.join(Self::STATE), &self.state));
        }
        if let Err(error) = result {
            log::warn!("could not save what is known of the slots: {error}");
        }
    }

    /// The slots of a game, for the user to choose. There are none if they cannot be told
    /// apart: see [`place`]. Nor are there any before a GBA game is recognized.
    pub fn slots(&self, game: &Game, chosen: u8) -> Vec<Slot> {
        // Emulators change the date of what they write, so that is all it takes.
        let stats = Stats::default();
        let known = Slots {
            names: &self.names,
            state: &self.state,
            stats: &stats,
        };
        let list = |place| known.list(game, &place, chosen);
        place(game).map(list).unwrap_or_default()
    }
}

struct Http(ureq::Agent);

impl Http {
    fn new() -> Self {
        let config = ureq::Agent::config_builder()
            .timeout_connect(Some(Duration::from_secs(5)))
            .timeout_global(Some(Duration::from_secs(60)))
            .http_status_as_error(false)
            // Another address would not match the signature.
            .max_redirects(0)
            .max_redirects_will_error(false)
            .user_agent(concat!("conchiglia/", env!("CARGO_PKG_VERSION")));
        Self(config.build().into())
    }
}

impl Transport for Http {
    fn send(&self, request: &Request) -> io::Result<Response> {
        let mut message = ureq::http::Request::builder()
            .method(request.method)
            .uri(&request.url);
        for (name, value) in &request.headers {
            message = message.header(*name, value);
        }
        let message = message.body(request.body).map_err(io::Error::other)?;
        let mut answer = self.0.run(message).map_err(ureq::Error::into_io)?;
        let signature = answer.headers().get(SIGNATURE_HEADER);
        Ok(Response {
            status: answer.status().as_u16(),
            signature: signature.and_then(|s| Some(s.to_str().ok()?.to_owned())),
            body: answer
                .body_mut()
                .with_config()
                .limit(MAX_BODY as u64)
                .read_to_vec()
                .map_err(ureq::Error::into_io)?,
        })
    }
}

/// A game to start, and the slot to play.
#[derive(Clone, Debug, PartialEq)]
pub struct Play {
    pub game: PathBuf,
    pub slot: u8,
}

/// What to do with the server.
#[derive(Default)]
pub struct Order {
    /// The games to share, each with the slot it is played with. Without any, only the
    /// names of the slots are.
    pub games: Vec<(Game, u8)>,
    /// Leaves the other slots out.
    pub slot: Option<u8>,
    /// Only tells whether the save is another on the server.
    pub compare: bool,
    /// The game to start afterwards.
    pub play: Option<Play>,
    pub tell: Tell,
}

/// When the user should hear how it went.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Tell {
    Always,
    /// If something has changed, or if there is a new problem.
    #[default]
    News,
    /// It would only distract from what the user has just done.
    Problems,
}

impl Order {
    /// `state` tells which slots there are on the server.
    fn items(&self, state: &State, names: &Names) -> Vec<Item> {
        let stats = Stats::default();
        let known = Slots {
            names,
            state,
            stats: &stats,
        };
        let mut items = Vec::new();
        for (game, chosen) in &self.games {
            let Some((place, shared)) = place(game).zip(game.shared_key.as_ref()) else {
                continue;
            };
            let mut found = known.items(game, &place, *chosen);
            if let Some(slot) = self.slot {
                let wanted = slots::key(shared, slot);
                found.retain(|item| item.key == wanted);
            }
            items.append(&mut found);
        }
        items
    }

    /// The games that still have to be read before their saves can be shared.
    fn unknown(&mut self, state: &State) -> impl Iterator<Item = &mut Game> {
        let games = self.games.iter_mut().map(|(game, _)| game);
        games.filter(|game| place(game).is_some() && is_needed(game, state))
    }
}

pub enum Outcome {
    Synced(Report),
    Compared(Result<Option<Difference>, Error>),
}

/// What there is at the end.
pub struct Ending {
    /// What is known about the slots now. `None` if that is not clear.
    pub shared: Option<Shared>,
    pub outcome: Outcome,
    /// The games that have a key now.
    pub games: Vec<Game>,
}

/// An order that is being carried out. Only one may run at a time.
pub struct Job {
    result: Receiver<Ending>,
    watch: Arc<Watch>,
    pub play: Option<Play>,
    pub tell: Tell,
}

impl Job {
    /// `folder` is where `shared` is kept, with the copies that keep the traffic low.
    pub fn start(
        account: Account,
        folder: PathBuf,
        mut shared: Shared,
        keys: Arc<Keys>,
        mut order: Order,
        wake: impl Fn() + Send + 'static,
    ) -> Self {
        let (sender, result) = channel();
        let watch = Arc::new(Watch::default());
        let watched = watch.clone();
        let (play, tell) = (order.play.clone(), order.tell);
        thread::spawn(move || {
            let what = if order.compare {
                "comparing"
            } else {
                "sharing"
            };
            let count = order.games.len();
            log::info!("{what} the saves of {count} games with {}", account.url());
            let client = Client::new(&account, Http::new());
            let before = shared.clone();
            let copies = folder.join("cloud");
            let Shared { names, state } = &mut shared;
            let is_new = |game: &Game| game.shared_key.is_none();
            let new: Vec<_> = order.games.iter().map(|(game, _)| is_new(game)).collect();
            let mut unread = Unread::default();
            let outcome = if order.compare {
                // Those that were not recognized before that have nothing to compare.
                let item = order.items(state, names).into_iter().next();
                let local = Local {
                    state,
                    names,
                    copies: &copies,
                };
                let compare = |item| sync::compare(&client, local, &item);
                Outcome::Compared(item.map_or(Ok(None), compare))
            } else {
                let local = Local {
                    state,
                    names,
                    copies: &copies,
                };
                let items = |state: &State, names: &Names| {
                    unread = watched.recognize(&keys, order.unknown(state), &wake);
                    order.items(state, names)
                };
                let go_on = |_, _| !watched.is_stopped();
                let mut report = sync::sync(&client, local, items, go_on);
                report.stopped |= unread.stopped;
                report.failed.append(&mut unread.failed);
                Outcome::Synced(report)
            };
            shared.save(&folder, &before);
            match &outcome {
                Outcome::Synced(report) => log::debug!("shared: {report:?}"),
                Outcome::Compared(result) => log::debug!("compared: {result:?}"),
            }
            let games = order.games.into_iter().zip(new);
            let games = games.filter(|((game, _), new)| *new && !is_new(game));
            let _ = sender.send(Ending {
                shared: Some(shared),
                outcome,
                games: games.map(|((game, _), _)| game).collect(),
            });
            wake();
        });
        Self {
            result,
            watch,
            play,
            tell,
        }
    }

    /// Ends it after the save it is working on.
    pub fn stop(&self) {
        self.watch.stop();
    }

    /// How far it is with recognizing games, while it does that.
    pub fn reading(&self) -> Option<Reading> {
        self.watch.reading()
    }

    /// `None` as long as it is running.
    pub fn result(&self) -> Option<Ending> {
        match self.result.try_recv() {
            Ok(ending) => Some(ending),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                let crashed = Report {
                    stopped: true,
                    ..Default::default()
                };
                Some(Ending {
                    shared: None,
                    outcome: Outcome::Synced(crashed),
                    games: Vec::new(),
                })
            }
        }
    }
}

/// Whether trying again is of no use: there is another server, or another version of it.
pub fn is_incompatible(error: &Error) -> bool {
    matches!(
        error,
        Error::OldServer | Error::OldClient | Error::Untrusted
    )
}

/// What to tell the user, and whether all went well.
pub fn summary(report: &Report) -> (String, bool) {
    if let Some(error) = &report.error {
        return (error.to_string(), false);
    }
    if let Some((path, error)) = report.failed.first() {
        return (format!("{}: {error}", path.display()), false);
    }
    if report.stopped {
        return ("interrupted".into(), false);
    }
    let (sent, received) = (report.sent(), report.received());
    if sent + received == 0 {
        return ("The saves are up to date".into(), true);
    }
    let mut message = format!("Saves synchronized: {sent} sent, {received} received");
    if !report.replaced.is_empty() {
        let count = report.replaced.len();
        message += &format!(". {count} replaced by a newer one, and kept as .bak");
    }
    (message, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nds::synthetic_rom;
    use conchiglia_core::gba;
    use std::fs;

    #[test]
    fn shares_raw_saves_of_games() {
        let folder = tempfile::tempdir().unwrap();
        let path = |name: &str| folder.path().join(name);
        fs::write(path("a.nds"), synthetic_rom("T", "AMCE", "A", 0)).unwrap();
        fs::write(path("tool.nds"), synthetic_rom("T", "####", "Tool", 0)).unwrap();
        let game = || Game::load(path("a.nds")).unwrap();
        let first = |game: &Game| place(game).map(|place| place.first);
        assert_eq!(first(&game()), Some(path("a.sav")));
        assert_eq!(first(&Game::load(path("tool.nds")).unwrap()), None);
        fs::create_dir(path("saves")).unwrap();
        fs::write(path("saves/a.sav"), "x").unwrap();
        assert_eq!(first(&game()), Some(path("saves/a.sav")));
        fs::remove_file(path("saves/a.sav")).unwrap();
        fs::write(path("a.dsv"), "x").unwrap();
        assert_eq!(first(&game()), None);
        assert!(Shared::default().slots(&game(), 0).is_empty());

        assert!(is_beside(&path("saves/a.sav2"), &path("a.nds")));
        assert!(is_beside(&path("a.sav"), &path("a.nds")));
        assert!(!is_beside(&path("saves/b.sav"), &path("a.nds")));
        assert!(!is_beside(&path("other/saves/a.sav"), &path("a.nds")));
    }

    #[test]
    fn shares_the_saves_of_recognized_gba_games() {
        let folder = tempfile::tempdir().unwrap();
        let path = |name: &str| folder.path().join(name);
        fs::write(path("a.gba"), gba::synthetic_rom("T", "ABCE")).unwrap();
        // Homebrew too, since the whole ROM makes its key.
        fs::write(path("b.gba"), gba::synthetic_rom("T", "")).unwrap();
        fs::write(path("b.sav"), [1; 512]).unwrap();
        let load = |name| (Game::load(path(name)).unwrap(), 0);
        let mut order = Order {
            games: vec![load("a.gba"), load("b.gba")],
            ..Default::default()
        };
        let state = State::default();
        let wanted = Place {
            first: path("a.sav"),
            format: Format::Emulator,
        };
        assert_eq!(place(&order.games[0].0), Some(wanted));
        assert!(order.items(&state, &Names::default()).is_empty());
        assert!(Shared::default().slots(&order.games[1].0, 0).is_empty());
        // The other one has no save anywhere.
        let unknown: Vec<_> = order.unknown(&state).collect();
        assert_eq!(unknown.len(), 1);
        let keys = Keys::load(path("keys.jsonl"));
        assert!(!Watch::default().recognize(&keys, unknown, || {}).stopped);
        let items = order.items(&state, &Names::default());
        assert_eq!((items.len(), &items[0].path), (1, &path("b.sav")));
        assert_eq!(Shared::default().slots(&order.games[1].0, 0).len(), 1);

        // Now nobody can tell whose the save is.
        fs::write(path("b.nds"), synthetic_rom("T", "AMCE", "A", 0)).unwrap();
        assert_eq!(place(&order.games[1].0), None);
        assert_eq!(order.items(&state, &Names::default()).len(), 0);
    }

    #[test]
    fn orders_choose_the_slots() {
        let folder = tempfile::tempdir().unwrap();
        let path = |name: &str| folder.path().join(name);
        fs::create_dir(path("saves")).unwrap();
        for (rom, code) in [("a.nds", "AMCE"), ("b.nds", "ABCE")] {
            fs::write(path(rom), synthetic_rom("T", code, "A", 0)).unwrap();
        }
        fs::write(path("saves/a.sav2"), "x").unwrap();
        let game = |name| Game::load(path(name)).unwrap();
        let mut shared = Shared::default();
        let files = |shared: &Shared, order: &Order| -> Vec<_> {
            let items = order.items(&shared.state, &shared.names).into_iter();
            items.map(|i| i.path).collect()
        };
        let mut order = Order {
            games: vec![(game("a.nds"), 0), (game("b.nds"), 3)],
            ..Default::default()
        };
        let all = ["a.sav", "saves/a.sav2", "b.sav", "saves/b.sav3"].map(path);
        assert_eq!(files(&shared, &order), all);
        order.slot = Some(2);
        assert_eq!(files(&shared, &order), [path("saves/a.sav2")]);

        // Kept from one time to the next.
        let slots = shared.slots(&game("a.nds"), 0);
        assert_eq!(slots.len(), 2);
        shared.names.set(&slots[1].key, "Second");
        shared.save(folder.path(), &Shared::default());
        assert!(!path("cloud.json").exists());
        let read = Shared::load(folder.path());
        let name = read.slots(&game("a.nds"), 0)[1].name.clone();
        assert_eq!(name.as_deref(), Some("Second"));
    }
}
