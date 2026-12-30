//! Using the app with a controller.
//!
//! The grid keeps its own selection. Everything else that can be reached
//! registers a [`Stop`] while it is drawn, and the d-pad moves egui's focus to
//! the nearest stop in the wanted direction.

use std::path::PathBuf;

use conchiglia_core::slots::MAX_NAME;
use egui::{
    Align, Button, Event, Id, Key, Layout, Modifiers, Rect, Response, RichText, ScrollArea, Ui,
    Vec2, vec2,
};

use super::hints::{Cap, Hint};
use super::theme::{self, MUTED};
use super::views::{dialog, primary};
use super::{App, Dialog, plural};
use crate::gamepad::{Message, Pad, Style};
use crate::library::{Listing, SortMode};
use crate::nds::Console;
use crate::rename;
use crate::sound::Sound;

pub const SEARCH_FIELD: &str = "search-field";
pub const FILE_NAME_FIELD: &str = "file-name-field";
pub const TEMPLATE_FIELD: &str = "template-field";
pub const GAME_FIELD: &str = "game-field";
pub const SLOT_NAME_FIELD: &str = "slot-name-field";
pub const VOLUME_SLIDER: &str = "volume-slider";
pub const LANGUAGE_BOX: &str = "language-box";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Zone {
    /// The tools above the grid.
    Top,
    Grid,
    Details,
    Dialog,
    Keyboard,
}

#[derive(Clone, Copy)]
pub struct Stop {
    pub id: Id,
    pub rect: Rect,
    clip: Rect,
    zone: Zone,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextTarget {
    Search,
    FileName,
    Template,
    Game,
    SlotName,
}

#[derive(Default)]
pub struct PadState {
    /// The controller was the last thing used, so its hints are shown.
    pub active: bool,
    pub style: Style,
    pub stops: Vec<Stop>,
    pub keyboard: Option<TextTarget>,
    lowercase: bool,
    scroll_to_focus: bool,
    /// Move the focus here as soon as it shows up.
    enter: Option<Zone>,
    /// The middle of the selected game, if it is on the screen.
    pub above: Option<f32>,
    pub simulated: Vec<Pad>,
    browsing: PathBuf,
    folders: Vec<PathBuf>,
    roms_here: usize,
}

impl App {
    /// Reads the controller, and turns presses on a focused widget into input
    /// that egui understands.
    pub(super) fn handle_pad(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        let other_input = raw.events.iter().any(|e| {
            matches!(
                e,
                Event::PointerMoved(_)
                    | Event::PointerButton { .. }
                    | Event::MouseWheel { .. }
                    | Event::Key { .. }
            )
        });
        if other_input && self.pad.active {
            self.pad.active = false;
            self.blur(ctx);
        }
        let mut presses = std::mem::take(&mut self.pad.simulated);
        while let Ok(message) = self.pad_events.try_recv() {
            match message {
                // Presses meant for the emulator arrive here as well.
                Message::Press(pad, style) if raw.focused => {
                    self.pad.style = style;
                    presses.push(pad);
                }
                Message::Press(..) => {}
                Message::Connected(name) => self.info(format!("{name} connected")),
                Message::Disconnected => {
                    self.pad.active = false;
                    self.info("Controller disconnected".into());
                }
            }
        }
        for pad in presses {
            log::debug!("controller {pad:?} in {:?}", self.zone(ctx));
            if !self.pad.active {
                self.pad.active = true;
                ctx.request_repaint();
            }
            self.press(ctx, raw, pad);
        }
    }

    /// Acts as if `pad` was pressed on a controller.
    #[doc(hidden)]
    pub fn simulate_pad(&mut self, pad: Pad, style: Style) {
        self.pad.style = style;
        self.pad.simulated.push(pad);
    }

    /// On Nintendo controllers, confirm is the button on the right.
    fn confirm_button(&self) -> Pad {
        let right = (self.pad.style == Style::Nintendo) != self.config.swap_buttons;
        if right { Pad::East } else { Pad::South }
    }

    fn back_button(&self) -> Pad {
        match self.confirm_button() {
            Pad::East => Pad::South,
            _ => Pad::East,
        }
    }

    fn focused_stop(&self, ctx: &egui::Context) -> Option<Stop> {
        let focused = ctx.memory(|m| m.focused())?;
        self.pad.stops.iter().find(|s| s.id == focused).copied()
    }

    pub(super) fn zone(&self, ctx: &egui::Context) -> Zone {
        if self.pad.keyboard.is_some() {
            Zone::Keyboard
        } else if self.dialog != Dialog::None {
            Zone::Dialog
        } else {
            self.focused_stop(ctx).map_or(Zone::Grid, |s| s.zone)
        }
    }

    fn press(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput, pad: Pad) {
        let zone = self.zone(ctx);
        if pad == self.confirm_button() {
            return self.confirm(ctx, raw, zone);
        }
        if pad == self.back_button() {
            return self.back(ctx, zone);
        }
        match (zone, pad) {
            (Zone::Grid, Pad::Up | Pad::Down | Pad::Left | Pad::Right) => self.move_in_grid(pad),
            (_, Pad::Up | Pad::Down | Pad::Left | Pad::Right) => self.move_focus(ctx, zone, pad),

            (Zone::Keyboard, Pad::West) => self.erase(),
            (Zone::Keyboard, Pad::North) => self.type_text(" "),
            (Zone::Keyboard, Pad::L1 | Pad::R1) => self.pad.lowercase = !self.pad.lowercase,
            (Zone::Keyboard, Pad::Start) => self.close_keyboard(),
            (Zone::Dialog, Pad::North) if self.dialog == Dialog::Folders => {
                self.open_browsed_folder(ctx);
            }
            (Zone::Dialog, Pad::West) if self.is_picking() => {
                self.pad.keyboard = Some(TextTarget::Game);
            }
            (Zone::Dialog, Pad::L1) if self.is_tidying() && !self.is_picking() => {
                self.switch_tab(-1)
            }
            (Zone::Dialog, Pad::R1) if self.is_tidying() && !self.is_picking() => {
                self.switch_tab(1)
            }
            (Zone::Dialog | Zone::Keyboard, _) => {}

            (_, Pad::L1) => self.cycle_sort(-1),
            (_, Pad::R1) => self.cycle_sort(1),
            (_, Pad::L2) => self.jump_rows(-3),
            (_, Pad::R2) => self.jump_rows(3),
            (_, Pad::North) => {
                if self.details_open {
                    self.close_details(ctx);
                } else if self.selected.is_some() {
                    self.details_open = true;
                    self.pad.enter = Some(Zone::Details);
                }
            }
            (_, Pad::West) => self.pad.keyboard = Some(TextTarget::Search),
            (Zone::Top, Pad::Start) => self.blur(ctx),
            (_, Pad::Start) => self.pad.enter = Some(Zone::Top),
            (_, Pad::Select) => self.dialog = Dialog::Settings,
            // Already handled as confirm or back.
            (_, Pad::South | Pad::East) => {}
        }
    }

    fn confirm(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput, zone: Zone) {
        if zone == Zone::Grid {
            if !self.order.is_empty() {
                self.play();
            } else if self.query.is_empty() {
                self.browse_folders();
            }
            return;
        }
        let Some(stop) = self.focused_stop(ctx) else {
            return;
        };
        let is = |name: &str| stop.id == Id::unique(name);
        if is(FILE_NAME_FIELD) {
            self.pad.keyboard = Some(TextTarget::FileName);
        } else if is(TEMPLATE_FIELD) {
            self.pad.keyboard = Some(TextTarget::Template);
        } else if is(GAME_FIELD) {
            self.pad.keyboard = Some(TextTarget::Game);
        } else if is(SLOT_NAME_FIELD) {
            self.pad.keyboard = Some(TextTarget::SlotName);
        } else if is(LANGUAGE_BOX) {
            self.next_language();
        } else {
            for pressed in [true, false] {
                raw.events.push(Event::Key {
                    key: Key::Enter,
                    physical_key: None,
                    pressed,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                });
            }
        }
    }

    fn back(&mut self, ctx: &egui::Context, zone: Zone) {
        match zone {
            Zone::Keyboard => self.close_keyboard(),
            Zone::Dialog => {
                self.leave_dialog();
                self.blur(ctx);
            }
            Zone::Top => self.blur(ctx),
            Zone::Details => self.close_details(ctx),
            Zone::Grid if self.details_open => self.close_details(ctx),
            Zone::Grid if !self.query.is_empty() => {
                self.query.clear();
                self.search_changed();
                self.cue(Sound::Close);
            }
            Zone::Grid => {}
        }
    }

    fn close_details(&mut self, ctx: &egui::Context) {
        self.details_open = false;
        self.blur(ctx);
    }

    /// Hands control back to the grid.
    pub(super) fn blur(&mut self, ctx: &egui::Context) {
        self.pad.enter = None;
        ctx.memory_mut(|m| {
            if let Some(id) = m.focused() {
                m.surrender_focus(id);
            }
        });
    }

    fn move_in_grid(&mut self, pad: Pad) {
        let count = self.order.len();
        let at = self.order.iter().position(|i| Some(*i) == self.selected);
        let Some(at) = at else {
            if pad == Pad::Up {
                self.pad.enter = Some(Zone::Top);
            }
            return;
        };
        let columns = self.columns.max(1);
        let last_row = (count - 1) / columns;
        match pad {
            Pad::Left if at % columns > 0 => self.move_selection(-1),
            Pad::Right if at % columns + 1 < columns && at + 1 < count => self.move_selection(1),
            Pad::Right if self.details_open => self.pad.enter = Some(Zone::Details),
            Pad::Up if at < columns => self.pad.enter = Some(Zone::Top),
            Pad::Up => self.move_selection(-(columns as isize)),
            Pad::Down if at / columns == last_row => {}
            Pad::Down => {
                let target = (at + columns).min(count - 1);
                self.move_selection((target - at) as isize);
            }
            _ => {}
        }
    }

    fn jump_rows(&mut self, rows: isize) {
        let at = self.order.iter().position(|i| Some(*i) == self.selected);
        if let Some(at) = at {
            let last = self.order.len() as isize - 1;
            let target = (at as isize + rows * self.columns as isize).clamp(0, last);
            self.move_selection(target - at as isize);
        }
    }

    fn cycle_sort(&mut self, step: isize) {
        const MODES: [SortMode; 3] = [SortMode::Title, SortMode::Recent, SortMode::MostPlayed];
        let at = MODES.iter().position(|m| *m == self.config.sort);
        let next = (at.unwrap_or(0) as isize + step).rem_euclid(3);
        self.set_sort(MODES[next as usize]);
        self.cue(Sound::Click);
    }

    fn move_focus(&mut self, ctx: &egui::Context, zone: Zone, pad: Pad) {
        let Some(from) = self.focused_stop(ctx) else {
            self.pad.enter = Some(zone);
            return;
        };
        if from.id == Id::unique(VOLUME_SLIDER) && matches!(pad, Pad::Left | Pad::Right) {
            let step = if pad == Pad::Left { -0.1 } else { 0.1 };
            self.config.volume = (self.config.volume + step).clamp(0.0, 1.0);
            self.cue(Sound::Click);
            return;
        }
        let stops: Vec<_> = self.pad.stops.iter().filter(|s| s.zone == zone).collect();
        let rects: Vec<_> = stops.iter().map(|s| s.rect).collect();
        match neighbor(&rects, from.rect, pad) {
            Some(index) => {
                let id = stops[index].id;
                ctx.memory_mut(|m| m.request_focus(id));
                self.pad.scroll_to_focus = true;
                self.cue(Sound::Move);
            }
            None => match (zone, pad) {
                (Zone::Top, Pad::Down) | (Zone::Details, Pad::Left) => self.blur(ctx),
                (Zone::Details, Pad::Up) => self.pad.enter = Some(Zone::Top),
                _ => {}
            },
        }
    }

    /// Makes a widget reachable with the controller.
    pub(super) fn stop(&mut self, ui: &Ui, response: &Response, zone: Zone) {
        self.stop_at(ui, response, response.rect, zone);
    }

    /// The same for one that looks smaller than it is.
    pub(super) fn stop_at(&mut self, ui: &Ui, response: &Response, rect: Rect, zone: Zone) {
        if !response.enabled() {
            return;
        }
        if self.pad.scroll_to_focus && response.has_focus() {
            self.pad.scroll_to_focus = false;
            response.scroll_to_me(None);
        }
        self.pad.stops.push(Stop {
            id: response.id,
            rect,
            clip: ui.clip_rect(),
            zone,
        });
    }

    /// Runs after drawing, when all the stops are known.
    pub(super) fn finish_pad(&mut self, ctx: &egui::Context) {
        if !self.pad.active {
            return;
        }
        let zone = self.zone(ctx);
        let modal = matches!(zone, Zone::Dialog | Zone::Keyboard);
        let focused = self.focused_stop(ctx);
        let lost = modal && focused.is_none_or(|s| s.zone != zone);
        let wanted = if lost { Some(zone) } else { self.pad.enter };
        if let Some(wanted) = wanted {
            let mut stops = self.pad.stops.iter().filter(|s| s.zone == wanted);
            let first = match self.pad.above {
                // The tool that is closest to the game.
                Some(x) if wanted == Zone::Top => {
                    let away = |s: &&Stop| (s.rect.center().x - x).abs();
                    stops.min_by(|a, b| away(a).total_cmp(&away(b)))
                }
                _ => stops.next(),
            };
            if let Some(stop) = first {
                let id = stop.id;
                ctx.memory_mut(|m| m.request_focus(id));
                self.pad.enter = None;
                self.pad.scroll_to_focus = true;
            }
            ctx.request_repaint();
        } else if let Some(stop) = focused {
            let layer = egui::LayerId::new(egui::Order::Tooltip, Id::unique("pad-focus"));
            let clip = stop.clip.expand(8.0);
            let painter = ctx.layer_painter(layer).with_clip_rect(clip);
            let rect = stop.rect.expand(2.0);
            // The tools are round.
            let most = if stop.zone == Zone::Top { 99.0 } else { 13.0 };
            let radius = (rect.height() / 2.0).min(most);
            theme::ring(&painter, rect, radius, 1.0);
        }
    }

    /// Button hints for the current place, the most important first.
    pub(super) fn pad_hints(&self, zone: Zone) -> Vec<Hint> {
        let hint = |pad, text| Hint {
            cap: Cap::Pad(pad),
            text,
            command: None,
        };
        let (confirm, back) = (self.confirm_button(), self.back_button());
        match zone {
            Zone::Grid if self.order.is_empty() && self.query.is_empty() => {
                vec![hint(confirm, "Open folder"), hint(Pad::Start, "Tools")]
            }
            Zone::Grid => {
                let details = if self.details_open {
                    "Close"
                } else {
                    "Details"
                };
                let search = if self.query.is_empty() {
                    hint(Pad::West, "Search")
                } else {
                    hint(back, "Clear search")
                };
                vec![
                    hint(confirm, "Play"),
                    hint(Pad::North, details),
                    search,
                    hint(Pad::R1, "Order"),
                    hint(Pad::Start, "Tools"),
                ]
            }
            Zone::Top | Zone::Details => vec![hint(confirm, "Select"), hint(back, "Back")],
            Zone::Dialog if self.dialog == Dialog::Folders => vec![
                hint(confirm, "Select"),
                hint(back, "Close"),
                hint(Pad::North, "Use this folder"),
            ],
            Zone::Dialog if self.is_picking() => vec![
                hint(confirm, "Select"),
                hint(back, "Back"),
                hint(Pad::West, "Search"),
            ],
            Zone::Dialog if self.is_tidying() => vec![
                hint(confirm, "Select"),
                hint(back, "Back"),
                hint(Pad::R1, "Next tab"),
            ],
            Zone::Dialog => vec![hint(confirm, "Select"), hint(back, "Close")],
            Zone::Keyboard => vec![
                hint(confirm, "Type"),
                hint(back, "Done"),
                hint(Pad::West, "Delete"),
                hint(Pad::North, "Space"),
            ],
        }
    }

    fn next_language(&mut self) {
        let all = crate::nds::Language::ALL;
        let at = all.iter().position(|l| *l == self.config.language);
        self.config.language = all[(at.unwrap_or(0) + 1) % all.len()];
        self.rearrange();
        self.cue(Sound::Click);
    }

    // On-screen keyboard.

    fn text_mut(&mut self) -> Option<&mut String> {
        Some(match self.pad.keyboard? {
            TextTarget::Search => &mut self.query,
            TextTarget::FileName => &mut self.rename_text,
            TextTarget::Template => &mut self.config.template,
            TextTarget::Game => &mut self.tidy.query,
            TextTarget::SlotName => &mut self.slot_text,
        })
    }

    fn text_changed(&mut self) {
        match self.pad.keyboard {
            Some(TextTarget::Search) => self.search_changed(),
            Some(TextTarget::Template) => self.refresh_plans(),
            _ => {}
        }
    }

    fn type_text(&mut self, text: &str) {
        let is_limited = self.pad.keyboard == Some(TextTarget::SlotName);
        if let Some(field) = self.text_mut() {
            if is_limited && field.chars().count() >= MAX_NAME {
                return;
            }
            field.push_str(text);
            self.text_changed();
            self.cue(Sound::Click);
        }
    }

    fn erase(&mut self) {
        if let Some(field) = self.text_mut() {
            field.pop();
            self.text_changed();
            self.cue(Sound::Close);
        }
    }

    fn close_keyboard(&mut self) {
        if self.pad.keyboard.take() == Some(TextTarget::FileName) {
            self.pad.enter = Some(Zone::Details);
        }
        self.cue(Sound::Close);
    }

    pub(super) fn draw_keyboard(&mut self, ui: &mut Ui) {
        const KEY: Vec2 = vec2(44.0, 38.0);
        const ROWS: [&str; 5] = [
            "1234567890",
            "QWERTYUIOP",
            "ASDFGHJKL'",
            "ZXCVBNM-_.",
            "()[]{}&!+,",
        ];
        let Some(target) = self.pad.keyboard else {
            return;
        };
        let title = match target {
            TextTarget::Search => "Search",
            TextTarget::FileName => "File name",
            TextTarget::Template => "Name template",
            TextTarget::Game => "Search a game",
            TextTarget::SlotName => "Name of the slot",
        };
        let mut done = false;
        let modal = dialog("keyboard-dialog").show(&ui.ctx().clone(), |ui| {
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
            ui.set_width(KEY.x * 10.0 + 6.0 * 9.0);
            let text = self.text_mut().cloned().unwrap_or_default();
            ui.horizontal(|ui| {
                ui.label(RichText::new(title).color(MUTED));
                if target == TextTarget::Search {
                    let count = self.order.len();
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let found = format!("{count} {}", plural(count, "game"));
                        ui.label(RichText::new(found).color(MUTED));
                    });
                }
            });
            ui.add(
                egui::Label::new(RichText::new(format!("{text}|")).font(theme::bold(20.0)))
                    .truncate(),
            );
            ui.add_space(4.0);
            for row in ROWS {
                ui.horizontal(|ui| {
                    for key in row.chars() {
                        let label = if self.pad.lowercase {
                            key.to_ascii_lowercase()
                        } else {
                            key
                        }
                        .to_string();
                        let button = Button::new(RichText::new(&label).font(theme::bold(16.0)));
                        let response = ui.add_sized(KEY, button);
                        self.stop(ui, &response, Zone::Keyboard);
                        if response.clicked() {
                            self.type_text(&label);
                        }
                    }
                });
            }
            ui.horizontal(|ui| {
                let wide = vec2((ui.available_width() - 18.0) / 4.0, KEY.y);
                let case = ui.add_sized(wide, Button::new("Aa"));
                self.stop(ui, &case, Zone::Keyboard);
                if case.clicked() {
                    self.pad.lowercase = !self.pad.lowercase;
                }
                let space = ui.add_sized(wide, Button::new("Space"));
                self.stop(ui, &space, Zone::Keyboard);
                if space.clicked() {
                    self.type_text(" ");
                }
                let delete = ui.add_sized(wide, Button::new("Delete"));
                self.stop(ui, &delete, Zone::Keyboard);
                if delete.clicked() {
                    self.erase();
                }
                let finish = ui.add_sized(wide, primary("Done"));
                self.stop(ui, &finish, Zone::Keyboard);
                done = finish.clicked();
            });
        });
        if done || modal.should_close() {
            self.close_keyboard();
        }
    }

    // Folder browser, because the system's own dialog needs a mouse.

    pub(super) fn browse_folders(&mut self) {
        let start = self
            .root
            .clone()
            .filter(|r| r.is_dir())
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| PathBuf::from("/"));
        self.browse(start);
        self.dialog = Dialog::Folders;
    }

    fn browse(&mut self, folder: PathBuf) {
        match Listing::read(&folder) {
            Ok(listing) => {
                self.pad.folders = listing.folders;
                self.pad.roms_here = match self.config.console {
                    Console::Ds => listing.roms.len(),
                    Console::Gba => listing.gba.len(),
                };
                self.pad.browsing = folder;
            }
            Err(error) => self.error(format!("This folder cannot be opened: {error}")),
        }
    }

    fn open_browsed_folder(&mut self, ctx: &egui::Context) {
        self.dialog = Dialog::None;
        self.blur(ctx);
        self.open_folder(ctx, self.pad.browsing.clone());
    }

    pub(super) fn draw_folders_dialog(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let mut go = None;
        let (mut open, mut close) = (false, false);
        let modal = dialog("folders-dialog").show(&ctx, |ui| {
            ui.set_width(520.0);
            ui.heading("Open folder");
            let here = self.pad.browsing.display().to_string();
            ui.add(egui::Label::new(RichText::new(here).color(MUTED)).truncate());
            let height = (ctx.content_rect().height() - 330.0).clamp(140.0, 380.0);
            ScrollArea::vertical()
                .id_salt(&self.pad.browsing)
                .max_height(height)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    let parent = self.pad.browsing.parent().map(PathBuf::from);
                    let up = parent.map(|p| ("..".to_owned(), p));
                    let inside = self.pad.folders.clone().into_iter().map(|p| {
                        let name = p.file_name().unwrap_or_default();
                        (name.to_string_lossy().into_owned(), p.clone())
                    });
                    for (name, path) in up.into_iter().chain(inside) {
                        ui.push_id(&path, |ui| {
                            let size = vec2(ui.available_width() - 8.0, 32.0);
                            let button = Button::new((name, egui::Atom::grow())).truncate();
                            let response = ui.add(button.min_size(size));
                            self.stop(ui, &response, Zone::Dialog);
                            if response.clicked() {
                                go = Some(path.clone());
                            }
                        });
                    }
                });
            let count = self.pad.roms_here;
            ui.label(
                RichText::new(format!(
                    "{count} {} directly in here",
                    plural(count, "game")
                ))
                .color(MUTED),
            );
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let use_it = ui.add(primary("Use this folder"));
                    self.stop(ui, &use_it, Zone::Dialog);
                    open = use_it.clicked();
                    let cancel = ui.button("Close");
                    self.stop(ui, &cancel, Zone::Dialog);
                    close = cancel.clicked();
                });
            });
        });
        if let Some(folder) = go {
            self.browse(folder);
        } else if open {
            self.open_browsed_folder(&ctx);
        } else if close || modal.should_close() {
            self.dialog = Dialog::None;
        }
    }

    pub(super) fn suggested_name(&self) -> Option<String> {
        let game = self.selected()?;
        Some(rename::file_stem(
            game,
            &self.config.template,
            self.config.language,
        ))
    }
}

/// The closest rectangle in the given direction. Being in line counts for more
/// than being near.
fn neighbor(rects: &[Rect], from: Rect, direction: Pad) -> Option<usize> {
    let score = |to: &Rect| {
        let delta = to.center() - from.center();
        let gap =
            |low: f32, high: f32, start: f32, end: f32| (start - high).max(low - end).max(0.0);
        let beside = gap(from.min.y, from.max.y, to.min.y, to.max.y);
        let above = gap(from.min.x, from.max.x, to.min.x, to.max.x);
        let (ahead, aside, drift) = match direction {
            Pad::Up => (-delta.y, above, delta.x),
            Pad::Down => (delta.y, above, delta.x),
            Pad::Left => (-delta.x, beside, delta.y),
            _ => (delta.x, beside, delta.y),
        };
        let sideways = matches!(direction, Pad::Left | Pad::Right);
        // Left and right never leave the row.
        let reachable = ahead > 4.0 && !(sideways && aside > 0.0);
        reachable.then_some(ahead + aside * 2.0 + drift.abs() * 0.3)
    };
    rects
        .iter()
        .enumerate()
        .filter_map(|(i, r)| Some((i, score(r)?)))
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, _)| i)
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::pos2;

    #[test]
    fn focus_moves_to_the_natural_neighbor() {
        let at = |x: f32, y: f32, w: f32| Rect::from_min_size(pos2(x, y), vec2(w, 30.0));
        // A wide button, a row of two, and another wide one.
        let rects = [
            at(0.0, 0.0, 300.0),
            at(0.0, 40.0, 80.0),
            at(90.0, 40.0, 80.0),
            at(0.0, 80.0, 300.0),
        ];
        let go = |from: usize, direction| neighbor(&rects, rects[from], direction);
        assert_eq!(go(0, Pad::Down), Some(2));
        assert_eq!(go(1, Pad::Right), Some(2));
        assert_eq!(go(2, Pad::Left), Some(1));
        assert_eq!(go(1, Pad::Down), Some(3));
        assert_eq!(go(3, Pad::Up), Some(2));
        assert_eq!(go(1, Pad::Left), None);
        assert_eq!(go(0, Pad::Right), None);
        assert_eq!(go(0, Pad::Up), None);
    }
}
