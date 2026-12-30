//! The egui front end: application state and event handling. Drawing lives in
//! [`views`], colors and custom shapes in [`theme`].

mod connect;
mod hints;
mod loading;
mod menu;
mod pad;
mod play;
mod slots;
mod theme;
mod tidy;
mod tools;
mod views;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use conchiglia_core::slots::Slot;
use egui::{Key, Modifiers, TextureHandle, TextureOptions};

use crate::cloud::{self, Tell};
use crate::covers::{self, CoverLoader, Request};
use crate::emulator::Session;
use crate::gamepad;
use crate::index::Index;
use crate::library::{self, Game, SortMode, arrange};
use crate::nds::{Console, RomInfo};
use crate::recognition::{Keys, Recognition};
use crate::rename::{self, Move, Plan, Status};
use crate::saves::Clues;
use crate::scan::{self, Event, Progress};
use crate::sound::{self, Sound};
use crate::store::{self, Config, Place, Stats};
use crate::update::{self, Updater, Version};

/// Cover textures kept in memory; the least recently seen go first.
const MAX_TEXTURES: usize = 160;
const MAX_RECENT: usize = 8;
/// Sorting is repeated at most this often while games stream in.
const REARRANGE_EVERY: Duration = Duration::from_millis(120);
/// Fastest rate of the sounds that can come in bursts.
const BURST_GAP: Duration = Duration::from_millis(65);
/// How often `--debug` reports the number of frames drawn.
const FRAME_REPORT: Duration = Duration::from_secs(10);

pub fn native_options() -> eframe::NativeOptions {
    eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_app_id("conchiglia")
            .with_inner_size([1120.0, 720.0])
            .with_min_inner_size([820.0, 540.0])
            .with_icon(theme::window_icon()),
        ..Default::default()
    }
}

enum CoverState {
    Loading,
    Missing,
    Ready {
        image: TextureHandle,
        last_seen: u64,
    },
}

#[derive(Clone, Copy, Default, PartialEq)]
enum Dialog {
    #[default]
    None,
    Rename,
    Saves,
    Duplicates,
    Settings,
    Connect,
    Shortcuts,
    Folders,
    ChooseSlot,
    NameSlot(slots::Naming),
    DeleteSlot(u8),
    /// See [`App::question`].
    Question,
}

struct Toast {
    text: String,
    is_error: bool,
    since: Instant,
}

struct Scan {
    events: Receiver<Event>,
    progress: Progress,
    started: Instant,
    arranged: Instant,
    /// `None` when games go straight to the grid. A refresh collects them here
    /// instead, so the grid stays put until the new list is complete.
    incoming: Option<Vec<Game>>,
    /// Saves without a game.
    spare: Vec<PathBuf>,
}

pub struct App {
    config: Config,
    saved_config: Config,
    stats: Stats,
    data_dir: PathBuf,
    index: Arc<Mutex<Index<RomInfo>>>,
    save_index: Arc<Mutex<Index<Clues>>>,
    /// Those of the GBA games.
    keys: Arc<Keys>,
    context: egui::Context,

    root: Option<PathBuf>,
    scan: Option<Scan>,
    /// Result of the last scan, shown briefly once it is over.
    scan_summary: Option<(Progress, Instant)>,
    scan_error: Option<String>,
    /// What the status strip shows, or has shown the last time.
    strip: loading::Strip,
    /// ROMs left out by the last scan because they are not games.
    hidden: usize,
    games: Vec<Game>,
    /// When each game reached the grid, for its entrance animation.
    births: Vec<Instant>,
    order: Vec<usize>,
    /// Index into `games`.
    selected: Option<usize>,
    /// Path to select once the running scan finishes.
    reselect: Option<PathBuf>,
    /// The selection is a default, not a choice, and may follow the first game.
    auto_selected: bool,

    loader: CoverLoader,
    covers: HashMap<String, CoverState>,
    icons: HashMap<PathBuf, TextureHandle>,

    query: String,
    focus_search: bool,
    scroll_to_selected: bool,
    columns: usize,
    details_open: bool,
    rename_text: String,
    dialog: Dialog,
    /// It was not there in the last frame.
    dialog_opened: bool,
    dialog_before: Dialog,
    question: Option<slots::Question>,
    plans: Vec<Plan>,
    undo: Vec<Vec<Move>>,
    session: Option<Session>,
    /// What is known about the save slots.
    shared: cloud::Shared,
    /// Those of the game with this path, as they were the last time.
    slot_list: Option<(PathBuf, Vec<Slot>)>,
    /// A GBA game is being read, to know its slots.
    recognition: Option<Recognition>,
    /// The one that could not be read. It is not tried again and again.
    unreadable: Option<PathBuf>,
    /// The game to start once it is recognized.
    play_recognized: Option<PathBuf>,
    /// The name that is typed for a slot.
    slot_text: String,
    /// Saves are being shared.
    cloud: Option<cloud::Job>,
    /// There are more to share when that ends.
    sync_later: bool,
    /// The names that slots were given in the meantime, by their keys.
    renamed: Vec<(String, String)>,
    /// The game to start once `cloud` has made room.
    play_next: Option<cloud::Play>,
    /// How it went the last time, and whether well.
    cloud_status: Option<(String, bool)>,
    tidy: tidy::Tidy,
    /// While the window to connect to a server is open.
    connect: Option<connect::Connect>,

    pad: pad::PadState,
    pad_events: Receiver<gamepad::Message>,

    player: sound::Player,
    /// What to play at the end of this frame.
    cue: Option<Sound>,
    last_burst: Instant,
    hovered_widget: Option<egui::Id>,
    /// Whether a dialog and the details were open in the last frame.
    was_open: (bool, bool),

    toast: Option<Toast>,

    updater: Updater,
    /// The new version that the user already knows about.
    told_version: Option<Version>,
    /// Open the new version when this one has closed.
    restart: bool,

    /// Draw the menu bar inside the window instead of using the system's.
    window_menu: bool,
    #[cfg(target_os = "macos")]
    native_menu: Option<menu::native::NativeMenu>,
    frames: u32,
    frames_since: Instant,
}

impl App {
    pub fn new(ctx: &egui::Context, path: Option<PathBuf>) -> Self {
        theme::install(ctx);
        let data_dir = store::data_dir();
        log::info!("data folder: {}", data_dir.display());
        let config: Config = store::load(&data_dir.join("config.json"));
        let wake = {
            let ctx = ctx.clone();
            move || ctx.request_repaint()
        };
        let mut app = Self {
            saved_config: config.clone(),
            stats: store::load(&data_dir.join("stats.json")),
            undo: store::load(&data_dir.join("last_rename.json")),
            loader: CoverLoader::new(data_dir.join("covers"), wake.clone()),
            root: None,
            scan: None,
            scan_summary: None,
            scan_error: None,
            strip: loading::Strip::default(),
            hidden: 0,
            games: Vec::new(),
            births: Vec::new(),
            order: Vec::new(),
            selected: None,
            reselect: None,
            auto_selected: true,
            covers: HashMap::new(),
            icons: HashMap::new(),
            query: String::new(),
            focus_search: false,
            scroll_to_selected: false,
            columns: 1,
            details_open: false,
            rename_text: String::new(),
            dialog: Dialog::None,
            dialog_opened: false,
            dialog_before: Dialog::None,
            question: None,
            plans: Vec::new(),
            session: None,
            shared: cloud::Shared::load(&data_dir),
            slot_list: None,
            recognition: None,
            unreadable: None,
            play_recognized: None,
            slot_text: String::new(),
            cloud: None,
            sync_later: false,
            renamed: Vec::new(),
            play_next: None,
            cloud_status: None,
            pad: pad::PadState::default(),
            pad_events: gamepad::listen(wake.clone()),
            player: sound::Player::new(),
            cue: None,
            last_burst: Instant::now(),
            hovered_widget: None,
            was_open: (false, false),
            toast: None,
            updater: Updater::new(data_dir.join("updates"), wake.clone()),
            told_version: None,
            restart: false,
            window_menu: !cfg!(target_os = "macos"),
            #[cfg(target_os = "macos")]
            native_menu: None,
            frames: 0,
            frames_since: Instant::now(),
            index: Arc::new(Mutex::new(Index::load(data_dir.join("index.jsonl")))),
            save_index: Arc::new(Mutex::new(Index::load(data_dir.join("saves.jsonl")))),
            keys: Arc::new(Keys::load(data_dir.join("gba-keys.jsonl"))),
            context: ctx.clone(),
            tidy: tidy::Tidy::default(),
            connect: None,
            data_dir,
            config,
        };
        if app.config.sounds {
            app.player.warm_up();
        }
        if app.config.updates {
            app.updater.start();
        }
        app.resume_session();
        match path.or_else(|| app.place().last_folder.clone()) {
            Some(file) if file.is_file() => {
                if let Some(console) = library::console_of(&file) {
                    app.config.console = console;
                }
                if let Some(parent) = file.parent() {
                    app.open_folder(ctx, parent.to_owned());
                }
                app.details_open = true;
                app.reselect = Some(file);
            }
            Some(folder) => app.open_folder(ctx, folder),
            None => {}
        }
        app
    }

    /// Forces the menu bar used on Windows and Linux, to try it on macOS.
    #[doc(hidden)]
    pub fn use_window_menu(&mut self) {
        self.window_menu = true;
    }

    /// Shows what appears when there is a new version.
    #[doc(hidden)]
    pub fn simulate_update(&mut self, version: &str) {
        self.updater.simulate(version);
    }

    /// The one that can take the place of this program, or be downloaded.
    fn new_version(&self) -> Option<Version> {
        match self.updater.state() {
            update::State::Ready(ready) => Some(ready.version),
            update::State::Manual(version) => Some(version),
            _ => None,
        }
    }

    /// Tells about a new version, once.
    fn announce_version(&mut self) {
        let version = self.new_version();
        if version.is_none() || version == self.told_version {
            return;
        }
        self.told_version = version;
        let text = match self.updater.state() {
            update::State::Ready(ready) => format!(
                "Conchiglia {} is ready: select the arrow at the top to restart",
                ready.version
            ),
            update::State::Manual(version) => format!("Conchiglia {version} is out"),
            _ => return,
        };
        self.info(text);
    }

    /// Goes over to the new version. The rest happens in [`eframe::App::on_exit`].
    fn update(&mut self, ctx: &egui::Context) {
        if !matches!(self.updater.state(), update::State::Ready(_)) {
            ctx.open_url(egui::OpenUrl::new_tab(update::PAGE));
        } else if self.may_change_files() {
            self.restart = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    /// What was chosen for the console whose games are shown.
    fn place(&self) -> &Place {
        self.config.place(self.config.console)
    }

    fn is_gba(&self) -> bool {
        self.config.console == Console::Gba
    }

    fn open_folder(&mut self, ctx: &egui::Context, folder: PathBuf) {
        if self.root.as_ref() != Some(&folder) {
            self.clear_library();
        }
        let place = self.config.place_mut(self.config.console);
        place.recent.retain(|p| *p != folder);
        place.recent.insert(0, folder.clone());
        place.recent.truncate(MAX_RECENT);
        place.last_folder = Some(folder.clone());
        self.root = Some(folder);
        self.rescan(ctx);
    }

    fn clear_library(&mut self) {
        self.games.clear();
        self.births.clear();
        self.order.clear();
        self.selected = None;
        self.auto_selected = true;
        self.reselect = None;
        self.query.clear();
        self.details_open = false;
        self.slot_list = None;
        self.play_recognized = None;
        self.tidy = tidy::Tidy::default();
    }

    /// Goes over to the games of another console, which are in a folder of their own.
    fn show_console(&mut self, ctx: &egui::Context, console: Console) {
        if self.config.console == console {
            return;
        }
        log::info!("showing the games for {}", console.name());
        self.config.console = console;
        self.clear_library();
        self.root = None;
        // This also stops it.
        self.scan = None;
        self.scan_summary = None;
        self.scan_error = None;
        self.hidden = 0;
        if let Some(folder) = self.place().last_folder.clone() {
            self.open_folder(ctx, folder);
        }
    }

    fn rescan(&mut self, ctx: &egui::Context) {
        let Some(root) = self.root.clone() else {
            return;
        };
        if self.reselect.is_none() {
            self.reselect = self.selected().map(|g| g.path.clone());
        }
        // Otherwise they would be taken for those of another slot.
        if self.session.is_none()
            && let Err(problem) = self.put_saves_back()
        {
            self.error(problem);
        }
        log::info!("scanning {}", root.display());
        let wake = {
            let ctx = ctx.clone();
            move || ctx.request_repaint()
        };
        let now = Instant::now();
        self.scan = Some(Scan {
            events: scan::start(
                root,
                self.config.console,
                self.config.show_homebrew,
                self.index.clone(),
                wake,
            ),
            progress: Progress::default(),
            started: now,
            arranged: now,
            incoming: (!self.games.is_empty()).then(Vec::new),
            spare: Vec::new(),
        });
        self.scan_summary = None;
    }

    fn receive_scan(&mut self) {
        let Some(mut scan) = self.scan.take() else {
            return;
        };
        let before = self.games.len();
        let mut finished = None;
        while let Ok(event) = scan.events.try_recv() {
            scan.progress.update(&event);
            match event {
                Event::Game(game) => match &mut scan.incoming {
                    Some(incoming) => incoming.push(*game),
                    None => {
                        self.games.push(*game);
                        self.births.push(Instant::now());
                    }
                },
                Event::Spare(path) => scan.spare.push(path),
                Event::Finished(result) => finished = Some(result),
                Event::Folder { .. } | Event::Downloading | Event::Hidden | Event::Unreadable => {}
            }
        }
        if let Some(result) = finished {
            self.finish_scan(scan, result);
            return;
        }
        if self.games.len() > before && scan.started.elapsed() >= loading::SHOW_AFTER {
            let step = scan.progress.fraction() * f32::from(Sound::STEPS - 1);
            self.cue_burst(Sound::Arrive(step as u8));
        }
        let first = before == 0 && !self.games.is_empty();
        if scan.incoming.is_none() && (first || scan.arranged.elapsed() >= REARRANGE_EVERY) {
            scan.arranged = Instant::now();
            self.rearrange();
            self.follow_selection();
        }
        self.scan = Some(scan);
    }

    fn finish_scan(&mut self, scan: Scan, result: std::io::Result<()>) {
        let elapsed = scan.started.elapsed();
        log::info!("found {} games in {elapsed:.0?}", scan.progress.loaded);
        if elapsed >= loading::SHOW_AFTER {
            self.scan_summary = Some((scan.progress, Instant::now()));
            self.cue(Sound::Ready);
        }
        if let Some(incoming) = scan.incoming {
            self.reselect = self
                .reselect
                .take()
                .or_else(|| self.selected().map(|g| g.path.clone()));
            self.games = incoming;
            self.births.clear();
            self.icons.clear();
            self.selected = None;
        }
        self.hidden = scan.progress.hidden;
        self.scan_error = result.err().map(|error| {
            log::warn!("cannot open the folder: {error}");
            error.to_string()
        });
        if scan.progress.unreadable > 0 {
            let count = scan.progress.unreadable;
            self.error(format!(
                "{count} {} could not be read",
                plural(count, "file")
            ));
        }
        self.rearrange();
        self.follow_selection();
        self.reselect = None;
        if self.selected.is_none() {
            self.select_automatically();
        }
        if self.dialog == Dialog::Rename {
            self.refresh_plans();
        }
        self.tidy.spare = scan.spare;
        self.slot_list = None;
        self.unreadable = None;
        self.games_changed();
        self.prepare_covers();
        self.sync_saves(Tell::News);
    }

    /// Fetches the covers that are still missing in the background, also for
    /// games nobody scrolled to yet.
    fn prepare_covers(&mut self) {
        let wanted = self.config.download_covers;
        self.loader.download_ahead.store(wanted, Ordering::Relaxed);
        if !wanted || self.is_gba() {
            return;
        }
        for game in &self.games {
            self.loader.request(Request {
                key: game.key(),
                game_code: cover_code(game),
                download: true,
                ahead: true,
            });
        }
    }

    fn follow_in_index(&self, moves: &[Move]) {
        let mut index = self.index.lock().unwrap_or_else(PoisonError::into_inner);
        index.follow(moves);
        let index = self.save_index.lock();
        index.unwrap_or_else(PoisonError::into_inner).follow(moves);
        self.keys.follow(moves);
    }

    /// GBA games are known by their name, so what belongs to them has to change with it.
    fn follow_names(&mut self, moves: &[Move]) {
        let is_gba = |m: &&Move| library::console_of(&m.from) == Some(Console::Gba);
        let mut has_changed = false;
        for step in moves.iter().filter(is_gba) {
            let (from, to) = (library::gba_key(&step.from), library::gba_key(&step.to));
            self.stats.follow(&from, &to);
            self.config.slots.remove(&to);
            if let Some(slot) = self.config.slots.remove(&from) {
                self.config.slots.insert(to.clone(), slot);
            }
            if let Err(error) = covers::follow_custom(&self.covers_dir(), &from, &to) {
                log::warn!("could not keep the cover of {to}: {error}");
            }
            self.covers.remove(&from);
            self.covers.remove(&to);
            has_changed = true;
        }
        if has_changed {
            self.write("stats.json", &self.stats);
        }
    }

    /// Selects the game we are waiting for, or else the first in the grid,
    /// unless the user already picked one.
    fn follow_selection(&mut self) {
        if let Some(wanted) = &self.reselect {
            let found = self.games.iter().position(|g| g.path == *wanted);
            if found.is_some() {
                self.reselect = None;
                self.select(found);
            }
        } else if self.auto_selected {
            self.select_automatically();
        }
    }

    fn select_automatically(&mut self) {
        let first = self.order.first().copied();
        if first != self.selected {
            self.select(first);
        }
        self.auto_selected = true;
    }

    /// Call after anything that affects order or filtering.
    fn rearrange(&mut self) {
        self.order = arrange(
            &self.games,
            &self.stats,
            self.config.sort,
            self.config.language,
            &self.query,
        );
    }

    fn set_sort(&mut self, sort: SortMode) {
        self.config.sort = sort;
        self.rearrange();
        self.select_automatically();
        self.scroll_to_selected = true;
    }

    fn search_changed(&mut self) {
        self.rearrange();
        self.select_automatically();
    }

    fn selected(&self) -> Option<&Game> {
        self.games.get(self.selected?)
    }

    fn select(&mut self, index: Option<usize>) {
        self.selected = index;
        self.auto_selected = false;
        self.scroll_to_selected = true;
        self.rename_text = self.selected().map(Game::stem).unwrap_or_default();
    }

    fn move_selection(&mut self, delta: isize) {
        let current = self
            .order
            .iter()
            .position(|i| Some(*i) == self.selected)
            .unwrap_or(0);
        if let Some(target) = current.checked_add_signed(delta)
            && let Some(index) = self.order.get(target)
        {
            self.select(Some(*index));
            self.cue(Sound::Move);
        }
    }

    fn write<T: serde::Serialize>(&self, file: &str, value: &T) {
        if let Err(error) = store::save(&self.data_dir.join(file), value) {
            log::warn!("could not save {file}: {error}");
        }
    }

    fn refresh_plans(&mut self) {
        let games: Vec<_> = self.games.iter().collect();
        self.plans = rename::plan(&games, &self.config.template, self.config.language);
    }

    fn apply_plans(&mut self, ctx: &egui::Context, plans: &[Plan]) {
        if !self.may_change_files() {
            return;
        }
        let mut done = Vec::new();
        let mut failure = None;
        for plan in plans.iter().filter(|p| p.status == Status::Ready) {
            if self.selected().is_some_and(|g| g.path == plan.from) {
                self.reselect = Some(plan.to.clone());
            }
            match rename::apply(plan) {
                Ok(moves) => {
                    self.follow_in_index(&moves);
                    self.follow_names(&moves);
                    done.push(moves);
                }
                Err(error) => failure = Some(error),
            }
        }
        let count = done.len();
        if count > 0 {
            self.undo = done;
            self.write("last_rename.json", &self.undo);
        }
        match failure {
            Some(error) => self.error(format!("Renamed {count}, then failed: {error}")),
            None => self.info(format!("Renamed {count} {}", plural(count, "game"))),
        }
        self.rescan(ctx);
    }

    fn undo_rename(&mut self, ctx: &egui::Context) {
        if !self.may_change_files() {
            return;
        }
        // Whatever cannot be undone stays in the list for another attempt.
        let mut error = None;
        let mut restored = Vec::new();
        self.undo.retain(|moves| match rename::undo(moves) {
            Ok(()) => {
                restored.extend(moves.iter().map(Move::reversed));
                false
            }
            Err(e) => {
                error = Some(e);
                true
            }
        });
        self.follow_in_index(&restored);
        self.follow_names(&restored);
        self.write("last_rename.json", &self.undo);
        match error {
            Some(e) => self.error(format!("Some files could not be restored: {e}")),
            None => self.info("Original names restored".into()),
        }
        self.rescan(ctx);
    }

    fn covers_dir(&self) -> PathBuf {
        self.data_dir.join("covers")
    }

    fn set_cover(&mut self, source: &Path) {
        let Some(key) = self.selected().map(Game::key) else {
            return;
        };
        match covers::set_custom(&self.covers_dir(), &key, source) {
            Ok(()) => drop(self.covers.remove(&key)),
            Err(error) => self.error(format!("{error:#}")),
        }
    }

    fn reset_cover(&mut self) {
        let Some(key) = self.selected().map(Game::key) else {
            return;
        };
        match covers::remove_custom(&self.covers_dir(), &key) {
            Ok(()) => drop(self.covers.remove(&key)),
            Err(error) => self.error(error.to_string()),
        }
    }

    /// Texture for a game's cover, requesting it the first time it is seen.
    fn cover(&mut self, ctx: &egui::Context, index: usize) -> Option<TextureHandle> {
        let game = &self.games[index];
        let key = game.key();
        match self.covers.get_mut(&key) {
            Some(CoverState::Ready { image, last_seen }) => {
                *last_seen = ctx.cumulative_frame_nr();
                Some(image.clone())
            }
            Some(_) => None,
            None => {
                self.loader.request(Request {
                    key: key.clone(),
                    game_code: cover_code(game),
                    download: self.config.download_covers,
                    ahead: false,
                });
                self.covers.insert(key, CoverState::Loading);
                None
            }
        }
    }

    /// The icon stored in the ROM itself, used while there is no cover.
    fn icon(&mut self, ctx: &egui::Context, index: usize) -> Option<TextureHandle> {
        let game = &self.games[index];
        if let Some(texture) = self.icons.get(&game.path) {
            return Some(texture.clone());
        }
        let size = [crate::nds::ICON_SIZE; 2];
        let pixels =
            egui::ColorImage::from_rgba_unmultiplied(size, &game.info.icon.as_ref()?.to_rgba());
        let texture = ctx.load_texture("rom-icon", pixels, TextureOptions::NEAREST);
        self.icons.insert(game.path.clone(), texture.clone());
        Some(texture)
    }

    fn receive_covers(&mut self, ctx: &egui::Context) {
        while let Ok(response) = self.loader.responses.try_recv() {
            let state = response.cover.map_or(CoverState::Missing, |image| {
                let size = [image.width() as usize, image.height() as usize];
                let pixels = egui::ColorImage::from_rgba_unmultiplied(size, image.as_raw());
                CoverState::Ready {
                    image: ctx.load_texture("cover", pixels, TextureOptions::LINEAR),
                    last_seen: ctx.cumulative_frame_nr(),
                }
            });
            self.covers.insert(response.key, state);
        }
        self.evict_covers(ctx.cumulative_frame_nr());
    }

    fn evict_covers(&mut self, frame: u64) {
        let mut seen: Vec<_> = self
            .covers
            .iter()
            .filter_map(|(key, state)| match state {
                CoverState::Ready { last_seen, .. } => Some((*last_seen, key.clone())),
                _ => None,
            })
            .collect();
        if seen.len() <= MAX_TEXTURES {
            return;
        }
        seen.sort();
        let excess = seen.len() - MAX_TEXTURES;
        for (last_seen, key) in seen.into_iter().take(excess) {
            if last_seen + 2 < frame {
                log::debug!("freeing the cover texture of {key}");
                self.covers.remove(&key);
            }
        }
    }

    fn info(&mut self, text: String) {
        self.notify(text, false);
    }

    fn error(&mut self, text: String) {
        self.notify(text, true);
    }

    fn notify(&mut self, text: String, is_error: bool) {
        if is_error {
            log::warn!("{text}");
            self.cue(Sound::Error);
        } else {
            log::info!("{text}");
            self.cue(Sound::Ready);
        }
        self.toast = Some(Toast {
            text,
            is_error,
            since: Instant::now(),
        });
    }

    fn choose_folder(&mut self, ctx: &egui::Context) {
        if self.pad.active {
            self.browse_folders();
            return;
        }
        let title = format!("Open a folder of {} games", self.config.console.name());
        let mut dialog = rfd::FileDialog::new().set_title(title);
        if let Some(root) = &self.root {
            dialog = dialog.set_directory(root);
        }
        if let Some(folder) = dialog.pick_folder() {
            self.open_folder(ctx, folder);
        }
    }

    fn choose_cover(&mut self) {
        let image = rfd::FileDialog::new()
            .add_filter("Images", &["png", "jpg", "jpeg"])
            .pick_file();
        if let Some(path) = image {
            self.set_cover(&path);
        }
    }

    /// Shows the selected file in the system's file manager.
    fn reveal(&mut self) {
        let Some(path) = self.selected().map(|g| g.path.clone()) else {
            return;
        };
        let mut command;
        if cfg!(target_os = "macos") {
            command = std::process::Command::new("open");
            command.arg("-R").arg(&path);
        } else if cfg!(windows) {
            command = std::process::Command::new("explorer");
            command.arg("/select,").arg(&path);
        } else {
            command = std::process::Command::new("xdg-open");
            command.arg(path.parent().unwrap_or(&path));
        }
        log::debug!("running {command:?}");
        if let Err(error) = command.spawn() {
            self.error(format!("Could not open the file manager: {error}"));
        }
    }

    /// Plays a sound at the end of the frame, unless a more important one wins.
    fn cue(&mut self, sound: Sound) {
        self.cue = self.cue.max(Some(sound));
    }

    fn cue_burst(&mut self, sound: Sound) {
        if self.last_burst.elapsed() >= BURST_GAP {
            self.last_burst = Instant::now();
            self.cue(sound);
        }
    }

    /// Finds out what happened in this frame and plays at most one sound.
    fn play_sounds(&mut self, ctx: &egui::Context) {
        let clicked = ctx.output(|o| {
            let click =
                |e: &egui::output::OutputEvent| matches!(e, egui::output::OutputEvent::Clicked(_));
            o.events.iter().any(click)
        });
        // Moving to a game has its own note.
        if clicked && !matches!(self.cue, Some(Sound::Move)) {
            self.cue(Sound::Click);
        }

        let dialog = self.dialog != Dialog::None || self.pad.keyboard.is_some();
        let open = (dialog, self.details_open);
        if open != self.was_open {
            let more = open > self.was_open && self.cue != Some(Sound::Close);
            self.cue(if more { Sound::Open } else { Sound::Close });
            self.was_open = open;
        }

        let hovered = ctx
            .interaction_snapshot(|i| i.hovered.iter().next().copied())
            .filter(|id| {
                ctx.read_response(*id)
                    .is_some_and(|r| r.enabled() && r.sense.senses_click())
            });
        if hovered != self.hovered_widget {
            self.hovered_widget = hovered;
            // Not when the content moves under a pointer that stands still.
            if hovered.is_some() && ctx.input(|i| i.pointer.is_moving()) {
                self.cue_burst(Sound::Hover);
            }
        }

        if let Some(sound) = self.cue.take()
            && self.config.sounds
        {
            log::debug!("sound {sound:?}");
            self.player.play(sound, self.config.volume);
        }
    }

    fn count_frame(&mut self) {
        self.frames += 1;
        let elapsed = self.frames_since.elapsed();
        if elapsed >= FRAME_REPORT {
            log::debug!("drew {} frames in {elapsed:.0?}", self.frames);
            self.frames = 0;
            self.frames_since = Instant::now();
        }
    }

    fn handle_drops(&mut self, ctx: &egui::Context) {
        let dropped = ctx.input(|i| i.raw.dropped_files.clone());
        let Some(path) = dropped.into_iter().next().map(|f| f.path().to_owned()) else {
            return;
        };
        if self.dialog == Dialog::Connect {
            self.read_code_in(&path);
        } else if path.is_dir() {
            self.open_folder(ctx, path);
        } else if self.details_open {
            self.set_cover(&path);
        } else {
            self.info("Open a game's details to drop a cover on it".into());
        }
    }

    fn handle_keys(&mut self, ctx: &egui::Context) {
        self.handle_shortcuts(ctx);
        let pressed = |modifiers, key| ctx.input_mut(|i| i.consume_key(modifiers, key));
        if ctx.egui_wants_keyboard_input() {
            return;
        }
        if pressed(Modifiers::NONE, Key::Escape) {
            if self.dialog != Dialog::None {
                self.leave_dialog();
            } else if self.details_open {
                self.details_open = false;
            } else if !self.query.is_empty() {
                self.query.clear();
                self.rearrange();
            }
        }
        if self.dialog != Dialog::None {
            return;
        }
        let columns = self.columns as isize;
        for (key, delta) in [
            (Key::ArrowLeft, -1),
            (Key::ArrowRight, 1),
            (Key::ArrowUp, -columns),
            (Key::ArrowDown, columns),
        ] {
            if pressed(Modifiers::NONE, key) {
                self.move_selection(delta);
            }
        }
        for (key, sort) in [
            (Key::Num1, SortMode::Title),
            (Key::Num2, SortMode::Recent),
            (Key::Num3, SortMode::MostPlayed),
        ] {
            if pressed(Modifiers::NONE, key) {
                self.set_sort(sort);
            }
        }
        if pressed(Modifiers::NONE, Key::Enter) {
            self.play();
        }
        if pressed(Modifiers::NONE, Key::Space) && self.selected.is_some() {
            self.details_open = !self.details_open;
        }
        if pressed(Modifiers::NONE, Key::F5) {
            self.rescan(ctx);
        }
    }
}

impl eframe::App for App {
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        self.handle_pad(ctx, raw);
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.receive_scan();
        self.receive_covers(ctx);
        self.receive_clues();
        self.receive_cloud();
        self.recognize_selected();
        self.announce_version();
        #[cfg(target_os = "macos")]
        self.sync_native_menu(ctx);
        if let Some(session) = &mut self.session {
            if session.is_running() {
                let soon = session.keep_focusing();
                let wait = if soon { 100 } else { 1000 };
                ctx.request_repaint_after(Duration::from_millis(wait));
            } else {
                self.finish_session();
                self.sync_saves(Tell::News);
                // Back to choosing what to play next.
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            }
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.count_frame();
        self.handle_drops(&ctx);
        self.handle_keys(&ctx);
        self.pad.stops.clear();
        self.pad.above = None;
        self.draw(ui);
        connect::close_unused(&mut self.connect, self.dialog);
        self.finish_pad(&ctx);
        self.play_sounds(&ctx);
        // Not while a widget is being edited, to avoid a write per keystroke.
        if self.config != self.saved_config && !ctx.egui_wants_keyboard_input() {
            self.write("config.json", &self.config);
            self.saved_config = self.config.clone();
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        log::info!("closing");
        self.finish_session();
        if self.config != self.saved_config {
            self.write("config.json", &self.config);
        }
        // Last, because the installer may close what is still open.
        if let update::State::Ready(ready) = self.updater.state()
            && let Err(error) = ready.install(self.restart)
        {
            log::error!("cannot update: {error:#}");
        }
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.94, 0.94, 0.94, 1.0]
    }
}

/// What the database of covers knows a game by. It has none for the GBA, and their codes
/// may be those of DS games.
fn cover_code(game: &Game) -> String {
    if game.is_gba() {
        String::new()
    } else {
        game.info.game_code.clone()
    }
}

fn plural(count: usize, noun: &str) -> String {
    if count == 1 {
        noun.to_owned()
    } else {
        format!("{noun}s")
    }
}
