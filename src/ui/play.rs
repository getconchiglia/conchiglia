//! Starting games with the right save, and sharing the saves before and after that.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use conchiglia_core::cloud::sync::Report;
use conchiglia_core::slots::{self, Slot};

use super::slots::{Question, slot_name};
use super::{App, Dialog};
use crate::cloud::{self, Difference, Error, Job, Order, Outcome, Play, Shared, Tell};
use crate::emulator::{self, Process, Session};
use crate::library::{Game, unix_seconds};
use crate::playing::{self, Held};
use crate::recognition::{Reading, Recognition};
use crate::sound::Sound;

impl App {
    /// The file that remembers which saves are not in their places.
    fn notes(&self) -> PathBuf {
        self.data_dir.join("playing.json")
    }

    /// Goes on with a game that was running when Conchiglia was closed.
    pub(super) fn resume_session(&mut self) {
        if let Some((swap, emulator)) = playing::running::<Process>(&self.notes()) {
            self.session = Some(Session::adopt(emulator, swap.key, swap.slot));
        }
    }

    /// Makes sure that every save is where it belongs. Nothing may be done with them
    /// otherwise, and the user should know why.
    pub(super) fn put_saves_back(&mut self) -> Result<(), String> {
        let changed = playing::put_back::<Process>(&self.notes()).map_err(|held| match held {
            Held::Running => "A game is already running".to_owned(),
            Held::Failed(error) => {
                format!("The save of the last game could not be put back: {error}")
            }
        })?;
        for place in &changed {
            self.refresh_saves(|game| cloud::is_beside(place, &game.path));
        }
        Ok(())
    }

    /// Looks for the saves of some games again.
    fn refresh_saves(&mut self, which: impl Fn(&Game) -> bool) {
        for game in self.games.iter_mut().filter(|g| which(g)) {
            game.refresh_saves();
        }
        self.slot_list = None;
    }

    pub(super) fn is_playing(&self, game: &Game) -> bool {
        let session = self.session.as_ref();
        session.is_some_and(|s| s.key == game.key())
    }

    /// Whether a game is about to start, as soon as its save was compared.
    pub(super) fn is_starting(&self, rom: &Path) -> bool {
        if self.play_recognized.as_deref() == Some(rom) {
            return true;
        }
        let job = self.cloud.as_ref().and_then(|job| job.play.as_ref());
        let play = self.play_next.as_ref().or(job);
        play.is_some_and(|play| play.game == rom)
    }

    /// The slot that a game is played with.
    pub(super) fn chosen_slot(&self, game: &Game) -> u8 {
        let slot = self.config.slots.get(&game.key()).copied();
        // Other saves know no slots.
        slot.filter(|_| cloud::place(game).is_some()).unwrap_or(0)
    }

    pub(super) fn choose_slot(&mut self, game: &Game, slot: u8) {
        if slot == 0 {
            self.config.slots.remove(&game.key());
        } else {
            self.config.slots.insert(game.key(), slot);
        }
        // An empty one is only there for as long as it is chosen.
        self.slot_list = None;
    }

    /// The slots of the selected game. While it is played, they are as they were before:
    /// the files are not where they belong. `None` if that is not known.
    pub(super) fn slots(&mut self) -> Option<Vec<Slot>> {
        let game = self.selected()?;
        if let Some((path, slots)) = &self.slot_list
            && *path == game.path
        {
            return Some(slots.clone());
        }
        if self.is_playing(game) {
            return None;
        }
        let slots = self.shared.slots(game, self.chosen_slot(game));
        self.slot_list = Some((game.path.clone(), slots.clone()));
        Some(slots)
    }

    /// Whether the slots of a game are not known before it is read.
    pub(super) fn is_unknown(&self, game: &Game) -> bool {
        game.shared_key.is_none()
            && self.unreadable.as_ref() != Some(&game.path)
            && cloud::place(game).is_some()
    }

    /// Reads the selected GBA game if its slots are shown, or the one to start.
    pub(super) fn recognize_selected(&mut self) {
        if let Some(running) = &self.recognition
            && let Some(key) = running.result()
        {
            let path = running.game.clone();
            self.recognition = None;
            self.recognized(&path, key);
        }
        let position = |path: &PathBuf| self.games.iter().position(|g| g.path == *path);
        let to_play = self.play_recognized.as_ref().map(position);
        if let Some(index) = to_play
            && index.is_none_or(|index| !self.is_unknown(&self.games[index]))
        {
            self.play_recognized = None;
            if index.is_some() {
                if self.selected != index {
                    self.select(index);
                }
                self.play();
            }
        }
        let shown = self.selected.filter(|_| self.details_open);
        let wanted = to_play.flatten().or(shown);
        let wanted = wanted.and_then(|index| self.games.get(index));
        let wanted = wanted.filter(|game| self.is_unknown(game)).cloned();
        let is_wanted = |r: &Recognition| wanted.as_ref().is_some_and(|g| g.path == r.game);
        // Nobody waits for another one any more.
        self.recognition = self.recognition.take().filter(is_wanted);
        let Some(game) = wanted.filter(|_| self.recognition.is_none()) else {
            return;
        };
        let ctx = self.context.clone();
        if let Some(key) = self.keys.known(&game.path) {
            self.recognized(&game.path, Some(key));
            // It may have to be started.
            ctx.request_repaint();
        } else {
            let wake = move || ctx.request_repaint();
            self.recognition = Some(Recognition::start(self.keys.clone(), game, wake));
        }
    }

    /// Takes note of the key of a game, or that it could not be read.
    fn recognized(&mut self, rom: &Path, key: Option<String>) {
        if key.is_none() {
            self.unreadable = Some(rom.to_owned());
        }
        if let Some(game) = self.games.iter_mut().find(|g| g.path == rom) {
            game.shared_key = key;
        }
        self.slot_list = None;
    }

    /// How far the games have been read, if that takes long enough to be told.
    pub(super) fn reading(&self) -> Option<Reading> {
        let job = self.cloud.as_ref().and_then(Job::reading);
        job.filter(|reading| reading.left.is_some())
    }

    /// Starts the selected game, unless there is something to ask before.
    pub(super) fn play(&mut self) {
        let Some(game) = self.selected().cloned() else {
            return;
        };
        if self.session.is_some() {
            return self.error("A game is already running".into());
        }
        if self.is_starting(&game.path) {
            return;
        }
        if let Err(problem) = self.put_saves_back() {
            return self.error(problem);
        }
        // Without that, nobody knows which saves there are to choose from.
        let has_slots = game.sidecars.iter().any(|p| slots::number(p).is_some());
        if self.is_unknown(&game) && (has_slots || self.config.cloud.is_ready()) {
            self.play_recognized = Some(game.path);
            self.context.request_repaint();
            return;
        }
        let slot = self.chosen_slot(&game);
        if slots::is_choice(&self.slots().unwrap_or_default(), slot) {
            self.dialog = Dialog::ChooseSlot;
            return;
        }
        let game = game.path;
        self.compare_and_start(Play { game, slot });
    }

    /// Finds out whether the save is another on the server before it starts the game.
    pub(super) fn compare_and_start(&mut self, play: Play) {
        let game = self.games.iter().find(|g| g.path == play.game);
        let is_shared = game.is_some_and(|g| cloud::place(g).is_some());
        if !is_shared || !self.config.cloud.is_ready() {
            self.start_game(&play);
        } else {
            self.share_slot(play, true);
        }
    }

    pub(super) fn sync_and_start(&mut self, play: Play) {
        self.share_slot(play, false);
    }

    fn share_slot(&mut self, play: Play, compare: bool) {
        if let Some(job) = &self.cloud {
            if job.play.is_none() {
                // All the others can wait.
                job.stop();
                self.play_next = Some(play);
            }
            return;
        }
        let game = self.games.iter().find(|g| g.path == play.game);
        self.order(Order {
            games: game.map(|g| (g.clone(), play.slot)).into_iter().collect(),
            slot: Some(play.slot),
            compare,
            play: Some(play),
            tell: Tell::Always,
        });
    }

    /// Starts the emulator. Returns whether that worked.
    pub(super) fn start_game(&mut self, play: &Play) -> bool {
        let Some(index) = self.games.iter().position(|g| g.path == play.game) else {
            return false;
        };
        if self.selected != Some(index) {
            self.select(Some(index));
        }
        let console = self.games[index].info.console;
        let chosen = self.config.place(console).emulator.clone();
        let Some(emulator) = chosen.or_else(|| emulator::detect(console)) else {
            let name = console.name();
            self.error(format!("Choose an emulator for {name} games first"));
            self.dialog = Dialog::Settings;
            return false;
        };
        // They are shown while the game is running.
        let slots = self.slots().unwrap_or_default();
        let (game, key) = (&self.games[index], self.games[index].key());
        let mut title = game.title(self.config.language);
        if slots.len() > 1
            && let Some(slot) = slots.iter().find(|s| s.number == play.slot)
        {
            title = format!("{title} with “{}”", slot_name(slot));
        }

        let notes = self.notes();
        let result = match slots::file(&play.game, play.slot).zip(cloud::place(game)) {
            Some((home, place)) => {
                let place = &place.first;
                playing::begin::<Process>(&notes, &key, play.slot, place, &home)
            }
            None => Ok(()),
        };
        if let Err(error) = result {
            self.error(format!("This save cannot be used: {error}"));
            return false;
        }
        match Session::start(&emulator, &play.game, key, play.slot) {
            Ok(session) => {
                if play.slot > 0
                    && let Err(error) = playing::follow(&notes, session.process())
                {
                    log::warn!("could not save {}: {error}", notes.display());
                }
                self.info(format!("Playing {title}"));
                self.cue(Sound::Play);
                self.session = Some(session);
                true
            }
            Err(error) => {
                self.error(format!("{error:#}"));
                if let Err(problem) = self.put_saves_back() {
                    self.error(problem);
                }
                false
            }
        }
    }

    /// Credits the session's time to its game, and puts its save back.
    pub(super) fn finish_session(&mut self) {
        let Some(session) = self.session.take() else {
            return;
        };
        let now = unix_seconds(SystemTime::now());
        log::info!("{} played for {:.0?}", session.key, session.elapsed());
        self.stats.record(&session.key, now, session.elapsed());
        self.write("stats.json", &self.stats);
        if let Err(problem) = self.put_saves_back() {
            self.error(problem);
        }
        self.refresh_saves(|game| game.key() == session.key);
        self.rearrange();
    }

    /// Shares all the saves in the background, unless something else has to end first.
    /// That will call this again.
    pub(super) fn sync_saves(&mut self, tell: Tell) {
        if !self.config.cloud.is_ready() || self.session.is_some() {
            return;
        }
        if self.cloud.is_some() {
            // It may be sharing those of the other console.
            self.sync_later = true;
            return;
        }
        self.sync_later = false;
        let is_shared = |g: &&Game| cloud::place(g).is_some();
        let games = self.games.iter().filter(is_shared);
        let games = games.map(|g| (g.clone(), self.chosen_slot(g))).collect();
        self.order(Order {
            games,
            tell,
            ..Default::default()
        });
    }

    /// Shares the saves of the selected game, or that of one of its slots.
    pub(super) fn sync_game(&mut self, slot: Option<u8>, tell: Tell) {
        if !self.config.cloud.is_ready() || self.session.is_some() || self.cloud.is_some() {
            return;
        }
        let games = self.selected().map(|g| (g.clone(), self.chosen_slot(g)));
        self.order(Order {
            games: games.into_iter().collect(),
            slot,
            tell,
            ..Default::default()
        });
    }

    fn order(&mut self, order: Order) {
        if let Err(problem) = self.put_saves_back() {
            return self.error(problem);
        }
        let ctx = self.context.clone();
        let wake = move || ctx.request_repaint();
        let (account, folder) = (self.config.cloud.clone(), self.data_dir.clone());
        let (shared, keys) = (self.shared.clone(), self.keys.clone());
        let job = Job::start(account, folder, shared, keys, order, wake);
        self.cloud = Some(job);
    }

    /// Changes what is known about the slots, and keeps it.
    pub(super) fn change_shared(&mut self, change: impl FnOnce(&mut Shared)) {
        let before = self.shared.clone();
        change(&mut self.shared);
        self.shared.save(&self.data_dir, &before);
        self.slot_list = None;
    }

    pub(super) fn name_slot(&mut self, key: String, name: &str) {
        self.change_shared(|shared| shared.names.set(&key, name));
        if self.cloud.is_some() {
            // It works with what was known before.
            self.renamed.push((key, name.to_owned()));
        } else {
            self.share_names();
        }
    }

    fn share_names(&mut self) {
        if self.config.cloud.is_ready() && self.session.is_none() {
            self.order(Order {
                tell: Tell::Problems,
                ..Default::default()
            });
        }
    }

    pub(super) fn receive_cloud(&mut self) {
        let Some(ending) = self.cloud.as_ref().and_then(Job::result) else {
            return;
        };
        let Some(job) = self.cloud.take() else {
            return;
        };
        if let Some(shared) = ending.shared {
            self.shared = shared;
        }
        for game in ending.games {
            self.recognized(&game.path, game.shared_key);
        }
        self.slot_list = None;
        let renamed = std::mem::take(&mut self.renamed);
        if !renamed.is_empty() {
            self.change_shared(|shared| {
                for (key, name) in &renamed {
                    shared.names.set(key, name);
                }
            });
        }
        match ending.outcome {
            Outcome::Synced(report) => self.synced(job, &report),
            Outcome::Compared(result) => {
                if let Some(play) = job.play {
                    self.compared(play, result);
                }
            }
        }
        if self.cloud.is_none() && self.sync_later {
            // This takes the names along.
            self.sync_saves(Tell::News);
        } else if !renamed.is_empty() && self.cloud.is_none() {
            self.share_names();
        }
    }

    fn compared(&mut self, play: Play, result: Result<Option<Difference>, Error>) {
        match result {
            Ok(difference) => {
                if self.has_failed() {
                    self.cloud_status = None;
                }
                match difference {
                    None => drop(self.start_game(&play)),
                    Some(difference) => self.ask(Question::Differs(play, difference)),
                }
            }
            Err(error) => {
                let known = self.has_failed();
                let message = error.to_string();
                self.cloud_status = Some((message.clone(), false));
                if !known {
                    self.cue(Sound::Error);
                    self.ask(Question::Unknown(play, message));
                } else if self.start_game(&play) {
                    // Said every time, as the progress of another device may be missing.
                    self.error(format!("Playing with the save on this computer: {message}"));
                }
            }
        }
    }

    fn synced(&mut self, job: Job, report: &Report) {
        self.receive_saves(report);
        if let Some(play) = self.play_next.take() {
            return self.compare_and_start(play);
        }
        let (message, good) = cloud::summary(report);
        let failed_before = self.has_failed();
        self.cloud_status = Some((message.clone(), good));
        let is_news = report.sent() + report.received() > 0;
        if let Some(play) = job.play {
            if !good {
                self.cue(Sound::Error);
                self.ask(Question::Unknown(play, message));
            } else if report.removed.is_empty() {
                self.start_game(&play);
            } else {
                // The user should know which save the game begins with.
                self.error("This save was deleted on another device".into());
            }
        } else if good {
            if job.tell == Tell::Always || (job.tell == Tell::News && is_news) {
                self.info(message);
            }
        } else if job.tell == Tell::Always || !failed_before {
            let wrong = report.error.as_ref().filter(|e| cloud::is_incompatible(e));
            if wrong.is_some() && self.dialog == Dialog::None {
                self.cue(Sound::Error);
                self.ask(Question::Incompatible(message));
            } else {
                self.error(format!("Saves not synchronized: {message}"));
            }
        }
    }

    /// Whether the last time that saves were shared did not go well.
    fn has_failed(&self) -> bool {
        self.cloud_status.as_ref().is_some_and(|(_, good)| !good)
    }

    /// Takes note of the saves that have changed here.
    fn receive_saves(&mut self, report: &Report) {
        if report.received() == 0 {
            return;
        }
        let changed = report.downloaded.iter().chain(&report.removed);
        let changed: Vec<_> = changed.collect();
        self.refresh_saves(|game| changed.iter().any(|s| cloud::is_beside(s, &game.path)));
        // The first slot is in use again where the chosen one was deleted elsewhere.
        for game in &self.games {
            let slot = self.config.slots.get(&game.key());
            let file = slot.and_then(|slot| slots::file(&game.path, *slot));
            if file.is_some_and(|file| report.removed.contains(&file)) {
                self.config.slots.remove(&game.key());
            }
        }
        self.rearrange();
        self.games_changed();
    }

    /// Whether files cannot be moved now. Tells the user why.
    pub(super) fn is_syncing(&mut self) -> bool {
        if self.cloud.is_some() {
            self.error("The saves are being synchronized. Try again in a moment".into());
        }
        self.cloud.is_some()
    }

    /// Whether files of games may be moved now. Tells the user why not.
    pub(super) fn may_change_files(&mut self) -> bool {
        if self.session.is_some() {
            self.error("Close the running game first".into());
            return false;
        }
        if self.is_syncing() {
            return false;
        }
        let result = self.put_saves_back();
        let is_free = result.is_ok();
        if let Err(problem) = result {
            self.error(problem);
        }
        is_free
    }

    /// Empties a slot of the selected game, here and on the other devices.
    pub(super) fn delete_slot(&mut self, number: u8) {
        if !self.may_change_files() {
            return;
        }
        let (Some(game), Some(slots)) = (self.selected().cloned(), self.slots()) else {
            return;
        };
        let Some(slot) = slots.iter().find(|s| s.number == number) else {
            return;
        };
        let mut result = Ok(None);
        self.change_shared(|shared| {
            result = slots::delete(slot, &mut shared.names, &mut shared.state);
        });
        let kept = match result {
            Ok(kept) => kept,
            Err(error) => return self.error(format!("The save could not be deleted: {error}")),
        };
        if self.chosen_slot(&game) == number {
            self.choose_slot(&game, 0);
        }
        self.refresh_saves(|other| other.path == game.path);
        self.rearrange();
        self.games_changed();
        let mut message = format!("“{}” deleted", slot_name(slot));
        if let Some(name) = kept.as_deref().and_then(Path::file_name) {
            message += &format!(". A copy is in {}", name.to_string_lossy());
        }
        self.info(message);
        self.cue(Sound::Close);
        self.sync_game(Some(number), Tell::Problems);
    }
}
