//! The tabs of the tidy up dialog that deal with lost saves and duplicates.
//! The one for file names is in [`super::views`].

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::SystemTime;

use egui::{
    Align, Button, Id, Key, Label, Layout, RichText, ScrollArea, Sense, TextEdit, Ui, vec2,
};

use super::pad::{GAME_FIELD, Zone};
use super::theme::{MUTED, TEXT, WARN};
use super::views::{ago, bytes, dialog, option, primary, region};
use super::{App, Dialog, plural};
use crate::duplicates::{self, Group, Kind};
use crate::library::{Game, matches, unix_seconds};
use crate::saves::{self, Clues, Match, Profile};

const TABS: [(Dialog, &str); 3] = [
    (Dialog::Rename, "File names"),
    (Dialog::Saves, "Lost saves"),
    (Dialog::Duplicates, "Duplicates"),
];

#[derive(Default)]
pub struct Tidy {
    /// Saves without a game, as found by the last scan.
    pub spare: Vec<PathBuf>,
    clues: HashMap<PathBuf, Clues>,
    reading: Option<Receiver<(PathBuf, Option<Clues>)>>,
    /// How many saves were read so far, and how many there are.
    read: (usize, usize),
    /// The saves of this scan were read, or are being read.
    investigated: bool,
    rows: Vec<SaveRow>,
    /// The save a game is being chosen for.
    picking: Option<usize>,
    /// Narrows down the games to choose from.
    pub query: String,
    focus_query: bool,
    copies: Vec<Copies>,
}

struct SaveRow {
    path: PathBuf,
    modified: u64,
    candidates: Vec<Match>,
    /// Index of the game to assign it to.
    game: Option<usize>,
    /// Move it to the trash instead. Never suggested, only chosen.
    discard: bool,
}

struct Copies {
    group: Group,
    /// Index of the only game to keep, or `None` to keep them all.
    keep: Option<usize>,
}

fn file_name(path: &Path) -> String {
    let name = path.file_name().unwrap_or_default();
    name.to_string_lossy().into_owned()
}

/// Two lines of text on the left and a button on the right.
fn row(
    ui: &mut Ui,
    title: &str,
    detail: RichText,
    button_width: f32,
    button: impl FnOnce(&mut Ui),
) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width() - 10.0, 46.0), Sense::hover());
    let (left, right) = rect.split_left_right_at_x(rect.max.x - button_width);
    let text = left.with_max_x(left.max.x - 14.0);
    region(ui, text, Layout::top_down(Align::Min), |ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.add_space(3.0);
        ui.add(Label::new(RichText::new(title).color(TEXT)).truncate());
        ui.add(Label::new(detail.small()).truncate());
    });
    region(ui, right, Layout::right_to_left(Align::Center), button);
}

impl App {
    /// GBA games do not say their title, so there are no names to propose.
    fn tabs(&self) -> &'static [(Dialog, &'static str)] {
        if self.is_gba() { &TABS[1..] } else { &TABS }
    }

    pub(super) fn open_tidy(&mut self, tab: Dialog) {
        let is_there = self.tabs().iter().any(|(t, _)| *t == tab);
        let tab = if is_there { tab } else { self.tabs()[0].0 };
        self.tidy.picking = None;
        match tab {
            Dialog::Rename => self.refresh_plans(),
            _ => self.investigate(),
        }
        self.dialog = tab;
    }

    /// Moves to the tab `step` places further.
    pub(super) fn switch_tab(&mut self, step: isize) {
        let tabs = self.tabs();
        let at = tabs.iter().position(|(tab, _)| *tab == self.dialog);
        if let Some(at) = at {
            let next = (at as isize + step).rem_euclid(tabs.len() as isize);
            self.open_tidy(tabs[next as usize].0);
            self.cue(crate::sound::Sound::Click);
        }
    }

    pub(super) fn is_tidying(&self) -> bool {
        TABS.iter().any(|(tab, _)| *tab == self.dialog)
    }

    pub(super) fn is_picking(&self) -> bool {
        self.dialog == Dialog::Saves && self.tidy.picking.is_some()
    }

    fn pick_game(&mut self, row: usize) {
        self.tidy.picking = Some(row);
        self.tidy.query.clear();
        // With a controller, the keyboard only opens when asked for.
        self.tidy.focus_query = !self.pad.active;
    }

    /// Goes one step back: from choosing a game to the list, or out.
    pub(super) fn leave_dialog(&mut self) {
        if self.dialog == Dialog::Saves && self.tidy.picking.take().is_some() {
            return;
        }
        self.dialog = match self.dialog {
            Dialog::NameSlot(naming) if naming.play => Dialog::ChooseSlot,
            _ => Dialog::None,
        };
    }

    /// Returns the tab that was clicked. Call [`App::open_tidy`] with it.
    pub(super) fn draw_tabs(&mut self, ui: &mut Ui) -> (Vec<egui::Response>, Option<Dialog>) {
        let mut responses = Vec::new();
        let mut chosen = None;
        ui.horizontal(|ui| {
            for &(tab, label) in self.tabs() {
                let current = tab == self.dialog;
                let response = ui.add(option(label, current));
                if response.clicked() && !current {
                    chosen = Some(tab);
                }
                responses.push(response);
            }
        });
        ui.add_space(4.0);
        (responses, chosen)
    }

    /// Call when a scan ends, because the numbers of the games change.
    pub(super) fn games_changed(&mut self) {
        self.tidy.investigated = false;
        self.tidy.reading = None;
        self.tidy.picking = None;
        self.tidy.rows.clear();
        self.tidy.copies.clear();
        self.tidy.clues.clear();
        if matches!(self.dialog, Dialog::Saves | Dialog::Duplicates) {
            self.investigate();
        }
    }

    /// Reads the saves in the background, once for each scan.
    fn investigate(&mut self) {
        if self.tidy.investigated || self.scan.is_some() {
            return;
        }
        self.tidy.investigated = true;
        self.find_duplicates();
        let mut wanted = self.tidy.spare.clone();
        let save = |i: &usize| self.games[*i].save.as_ref().map(|s| s.path.clone());
        let copies = self.tidy.copies.iter().flat_map(|c| &c.group.games);
        wanted.extend(copies.filter_map(save));
        let others: Vec<_> = (0..self.games.len())
            .filter_map(|i| save(&i))
            .filter(|p| !wanted.contains(p))
            .collect();
        self.tidy.read = (0, wanted.len() + others.len());
        let ctx = self.context.clone();
        let wake = move || ctx.request_repaint();
        let index = self.save_index.clone();
        self.tidy.reading = Some(saves::investigate(wanted, others, index, wake));
        self.match_saves();
    }

    pub(super) fn receive_clues(&mut self) {
        let Some(reading) = &self.tidy.reading else {
            return;
        };
        loop {
            match reading.try_recv() {
                Ok((path, clues)) => {
                    self.tidy.read.0 += 1;
                    if let Some(clues) = clues {
                        self.tidy.clues.insert(path, clues);
                    }
                }
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => break,
            }
        }
        self.tidy.reading = None;
        self.match_saves();
        self.find_duplicates();
    }

    fn match_saves(&mut self) {
        let clues = &self.tidy.clues;
        let profiles: Vec<_> = self
            .games
            .iter()
            .map(|g| Profile::new(g, g.save.as_ref().and_then(|s| clues.get(&s.path))))
            .collect();
        let candidates: Vec<_> = self
            .tidy
            .spare
            .iter()
            .map(|path| saves::candidates(path, clues.get(path), &profiles))
            .collect();
        // Names alone would give suggestions that change a moment later.
        let pairs = if self.tidy.reading.is_none() {
            saves::pair(&candidates, &profiles)
        } else {
            vec![None; candidates.len()]
        };
        let mut rows: Vec<_> = self
            .tidy
            .spare
            .iter()
            .zip(candidates)
            .zip(pairs)
            .map(|((path, candidates), game)| {
                if let Some(best) = candidates.first() {
                    let title = self.games[best.game].title(self.config.language);
                    let sure = if game.is_some() { "" } else { ", not sure" };
                    let (reason, score) = (&best.reason, best.score);
                    log::debug!("{}: {title} ({reason}, {score}{sure})", file_name(path));
                }
                SaveRow {
                    path: path.clone(),
                    modified: std::fs::metadata(path)
                        .and_then(|m| m.modified())
                        .map_or(0, unix_seconds),
                    candidates,
                    game,
                    discard: false,
                }
            })
            .collect();
        let blank = |r: &SaveRow| clues.get(&r.path).is_some_and(|c| c.blank);
        rows.sort_by_key(|r| (blank(r), r.game.is_none(), r.path.clone()));
        self.tidy.rows = rows;
    }

    fn find_duplicates(&mut self) {
        let clues = &self.tidy.clues;
        let is_blank = |p: &Path| clues.get(p).is_some_and(|c| c.blank);
        self.tidy.copies = duplicates::find(&self.games, &self.stats, is_blank)
            .into_iter()
            .map(|group| Copies {
                // Anything but a plain copy may be there on purpose.
                keep: (group.kind == Kind::SameDump).then(|| group.games[0]),
                group,
            })
            .collect();
    }

    /// The save of a game that has something in it.
    fn progress(&self, game: &Game) -> Option<u64> {
        let save = game.save.as_ref()?;
        let blank = self.tidy.clues.get(&save.path).is_some_and(|c| c.blank);
        (!blank).then_some(save.modified)
    }

    /// Assigns saves to games, and moves the ones marked for it to the trash.
    fn apply_saves(&mut self, ctx: &egui::Context) {
        if !self.may_change_files() {
            return;
        }
        let mut done = Vec::new();
        let mut failure = None;
        let mut discarded = 0;
        for row in &self.tidy.rows {
            if row.discard {
                log::debug!("discarding {}", row.path.display());
                match duplicates::trash(&row.path) {
                    Ok(()) => discarded += 1,
                    Err(error) => failure = Some(error),
                }
                continue;
            }
            let Some(game) = row.game else {
                continue;
            };
            match saves::assign(&row.path, &self.games[game].path) {
                Ok(moves) => {
                    self.follow_in_index(&moves);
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
        let mut parts = Vec::new();
        if count > 0 || discarded == 0 {
            parts.push(format!("Assigned {count} {}", plural(count, "save")));
        }
        if discarded > 0 {
            let noun = plural(discarded, "save");
            parts.push(format!("Moved {discarded} {noun} to the Trash"));
        }
        let summary = parts.join(". ");
        match failure {
            Some(error) => self.error(format!("{summary}. Then failed: {error}")),
            None => self.info(summary),
        }
        self.rescan(ctx);
    }

    /// Games that would go to the trash, each with the one that stays.
    fn unwanted(&self) -> Vec<(usize, usize)> {
        let copies = self.tidy.copies.iter();
        copies
            .filter_map(|c| Some((c.keep?, &c.group.games)))
            .flat_map(|(keep, games)| games.iter().map(move |g| (*g, keep)))
            .filter(|(game, keep)| game != keep)
            .collect()
    }

    fn discard_duplicates(&mut self, ctx: &egui::Context) {
        if !self.may_change_files() {
            return;
        }
        let mut count = 0;
        let mut failure = None;
        for (game, keep) in self.unwanted() {
            let (game, keep) = (&self.games[game].path, &self.games[keep].path);
            match duplicates::discard(game, keep, duplicates::trash) {
                Ok(files) => {
                    log::info!("{} went to the trash: {files} files", game.display());
                    count += 1;
                }
                Err(error) => failure = Some(error),
            }
        }
        match failure {
            Some(error) => self.error(format!("Removed {count}, then failed: {error}")),
            None => self.info(format!(
                "Moved {count} {} to the Trash",
                plural(count, "game")
            )),
        }
        self.rescan(ctx);
    }

    pub(super) fn draw_saves_dialog(&mut self, ui: &mut Ui) {
        if let Some(row) = self.tidy.picking {
            self.draw_game_picker(ui, row);
            return;
        }
        let ctx = ui.ctx().clone();
        let now = unix_seconds(SystemTime::now());
        let (mut apply, mut undo, mut close) = (false, false, false);
        let mut tab = None;
        let modal = dialog("saves-dialog").show(&ctx, |ui| {
            ui.set_width(760.0_f32.min(ctx.content_rect().width() - 80.0));
            let tabs;
            (tabs, tab) = self.draw_tabs(ui);
            let mut mark = None;
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("These saves match no game. Give them one, or remove them.")
                        .color(MUTED),
                );
                let mut rest = self.tidy.rows.iter().filter(|r| r.game.is_none()).peekable();
                if rest.peek().is_none() || self.tidy.reading.is_some() {
                    return;
                }
                let all = rest.all(|r| r.discard);
                let label = if all { "Remove none" } else { "Remove all without a game" };
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let button = ui.button(label);
                    if button.clicked() {
                        for row in self.tidy.rows.iter_mut().filter(|r| r.game.is_none()) {
                            row.discard = !all;
                        }
                    }
                    mark = Some(button);
                });
            });
            ui.add_space(4.0);
            let height = (ctx.content_rect().height() - 330.0).clamp(150.0, 380.0);
            if self.tidy.rows.is_empty() {
                ui.add_space(24.0);
                let text = if self.scan.is_some() {
                    "Still looking for games."
                } else {
                    "Every save belongs to a game."
                };
                ui.vertical_centered(|ui| ui.label(text));
                ui.add_space(24.0);
            } else {
                ScrollArea::vertical()
                    .max_height(height)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        for i in 0..self.tidy.rows.len() {
                            self.draw_save(ui, i, now);
                        }
                    });
            }
            ui.add_space(4.0);
            let count = self.tidy.rows.iter().filter(|r| r.game.is_some()).count();
            let discarded = self.tidy.rows.iter().filter(|r| r.discard).count();
            let (read, total) = self.tidy.read;
            let summary = if self.tidy.reading.is_some() {
                format!("Looking inside the saves, {read} of {total}")
            } else {
                format!(
                    "{count} to assign, {discarded} to remove, {} left alone. Replaced saves are kept as “(previous)”.",
                    self.tidy.rows.len() - count - discarded
                )
            };
            ui.label(RichText::new(summary).color(MUTED));
            ui.horizontal(|ui| {
                let undo_button =
                    ui.add_enabled(!self.undo.is_empty(), Button::new("Undo last rename"));
                undo = undo_button.clicked();
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let label = match (count, discarded) {
                        (_, 0) => format!("Assign {count} {}", plural(count, "save")),
                        (0, _) => {
                            let noun = plural(discarded, "save");
                            format!("Move {discarded} {noun} to the Trash")
                        }
                        _ => format!("Assign {count}, remove {discarded}"),
                    };
                    let ready = count + discarded > 0 && self.scan.is_none();
                    let button = ui.add_enabled(ready, primary(&label));
                    apply = button.clicked();
                    let done = ui.button("Close");
                    close = done.clicked();
                    // The first one gets the focus: closing is harmless.
                    self.stop(ui, &done, Zone::Dialog);
                    self.stop(ui, &button, Zone::Dialog);
                });
                self.stop(ui, &undo_button, Zone::Dialog);
            });
            for button in tabs.into_iter().chain(mark) {
                self.stop(ui, &button, Zone::Dialog);
            }
        });
        if let Some(tab) = tab {
            self.open_tidy(tab);
        } else if apply {
            self.apply_saves(&ctx);
        } else if undo {
            self.undo_rename(&ctx);
        }
        if close || modal.should_close() {
            self.leave_dialog();
        }
    }

    fn draw_save(&mut self, ui: &mut Ui, index: usize, now: u64) {
        let save = &self.tidy.rows[index];
        let clues = self.tidy.clues.get(&save.path);
        let inside = match clues {
            Some(clues) if clues.blank => "Empty, nothing to recover".to_owned(),
            Some(clues) => clues
                .preview()
                .map_or("No readable text".into(), |p| format!("Inside: {p}")),
            None => String::new(),
        };
        let mut detail = RichText::new(format!("{}   {inside}", ago(now, save.modified)));
        detail = detail.color(MUTED);
        let mut label = "Choose a game".to_owned();
        if let Some(game) = save.game {
            let target = &self.games[game];
            label = target.title(self.config.language);
            let reason = save.candidates.iter().find(|m| m.game == game);
            let reason = reason.map_or("Your choice", |m| &m.reason);
            detail = match (&target.save, self.progress(target)) {
                (None, _) => RichText::new(reason).color(MUTED),
                (Some(_), None) => {
                    RichText::new(format!("{reason}. Replaces an empty save")).color(MUTED)
                }
                (Some(_), Some(time)) => {
                    RichText::new(format!("Replaces the save from {}", ago(now, time))).color(WARN)
                }
            };
        }
        let blank = clues.is_some_and(|c| c.blank);
        let discard = save.discard;
        if discard {
            let color = if blank { MUTED } else { WARN };
            detail = RichText::new(format!("Goes to the Trash   {inside}")).color(color);
        }
        let assigned = save.game.is_some();
        let title = self
            .root
            .as_ref()
            .and_then(|r| save.path.strip_prefix(r).ok())
            .unwrap_or(&save.path)
            .display()
            .to_string();
        let mut buttons = None;
        ui.push_id(("save", index), |ui| {
            row(ui, &title, detail, 370.0, |ui| {
                let trash = option("Remove", discard).min_size(vec2(84.0, 34.0));
                let trash = ui.add(trash);
                let width = ui.available_width();
                let choose = option(&label, assigned).truncate();
                let choose = choose.min_size(vec2(width, 34.0));
                buttons = Some((ui.add(choose), trash));
            });
        });
        let (choose, trash) = buttons.expect("the row always has buttons");
        self.stop(ui, &choose, Zone::Dialog);
        self.stop(ui, &trash, Zone::Dialog);
        if choose.clicked() {
            self.pick_game(index);
        } else if trash.clicked() {
            let row = &mut self.tidy.rows[index];
            row.discard = !row.discard;
            row.game = None;
        }
    }

    fn draw_game_picker(&mut self, ui: &mut Ui, index: usize) {
        let ctx = ui.ctx().clone();
        let now = unix_seconds(SystemTime::now());
        let mut chosen = None;
        let mut close = false;
        let modal = dialog("save-game-dialog").show(&ctx, |ui| {
            ui.set_width(620.0_f32.min(ctx.content_rect().width() - 80.0));
            ui.heading("Which game is it from?");
            let save = &self.tidy.rows[index];
            let mut about = file_name(&save.path);
            if let Some(text) = self.tidy.clues.get(&save.path).and_then(Clues::preview) {
                about += &format!("   Inside: {text}");
            }
            ui.add(Label::new(RichText::new(about).color(MUTED)).truncate());
            ui.add_space(4.0);
            let edit = TextEdit::singleline(&mut self.tidy.query)
                .id(Id::unique(GAME_FIELD))
                .hint_text("Search by title, file name or code")
                .desired_width(f32::INFINITY)
                .margin(vec2(10.0, 7.0));
            let search = ui.add(edit);
            if std::mem::take(&mut self.tidy.focus_query) {
                search.request_focus();
            }
            let entered = search.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            let searching = !self.tidy.query.trim().is_empty();
            let save = &self.tidy.rows[index];

            // Likely games first, then the rest by title.
            let mut list: Vec<_> = save
                .candidates
                .iter()
                .map(|m| (m.game, Some(m.reason.clone())))
                .collect();
            let mut rest: Vec<_> = (0..self.games.len())
                .filter(|i| list.iter().all(|(g, _)| g != i))
                .collect();
            rest.sort_by_cached_key(|i| self.games[*i].title(self.config.language).to_lowercase());
            list.extend(rest.into_iter().map(|i| (i, None)));
            let current = save.game;
            let language = self.config.language;
            list.retain(|(i, _)| matches(&self.games[*i], language, &self.tidy.query));
            if entered && searching {
                chosen = list.first().map(|(game, _)| Some(*game));
            }

            let height = (ctx.content_rect().height() - 340.0).clamp(150.0, 420.0);
            ScrollArea::vertical()
                .max_height(height)
                .auto_shrink(false)
                .show(ui, |ui| {
                    if list.is_empty() {
                        ui.label(RichText::new("No game matches.").color(MUTED));
                    }
                    if !searching {
                        let nothing = ui.add(
                            Button::new("Leave it alone")
                                .min_size(vec2(ui.available_width() - 10.0, 34.0)),
                        );
                        self.stop(ui, &nothing, Zone::Dialog);
                        if nothing.clicked() {
                            chosen = Some(None);
                        }
                    }
                    for (game, reason) in list {
                        let target = &self.games[game];
                        let has = match (&target.save, self.progress(target)) {
                            (None, _) => "No save".to_owned(),
                            (_, None) => "Empty save".to_owned(),
                            (_, Some(time)) => format!("Save from {}", ago(now, time)),
                        };
                        let detail = reason.map_or(has.clone(), |r| format!("{r}   {has}"));
                        let region = target.info.region();
                        let title = format!("{}  ({region})", target.title(self.config.language));
                        let mut response = None;
                        ui.push_id(("game", game), |ui| {
                            row(
                                ui,
                                &title,
                                RichText::new(detail).color(MUTED),
                                110.0,
                                |ui| {
                                    let button = option("This one", current == Some(game));
                                    response = Some(ui.add(button.min_size(vec2(100.0, 34.0))));
                                },
                            );
                        });
                        if let Some(response) = response {
                            self.stop(ui, &response, Zone::Dialog);
                            if response.clicked() {
                                chosen = Some(Some(game));
                            }
                        }
                    }
                });
            ui.add_space(4.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let back = ui.button("Back");
                self.stop(ui, &back, Zone::Dialog);
                close = back.clicked();
            });
            // Last, so that a controller starts from the games.
            self.stop(ui, &search, Zone::Dialog);
        });
        if let Some(game) = chosen {
            // A game can only take one save.
            for row in &mut self.tidy.rows {
                if row.game == game {
                    row.game = None;
                }
            }
            self.tidy.rows[index].game = game;
            self.tidy.rows[index].discard = false;
            self.tidy.picking = None;
        } else if close || modal.should_close() {
            self.tidy.picking = None;
        }
    }

    pub(super) fn draw_duplicates_dialog(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let now = unix_seconds(SystemTime::now());
        let (mut apply, mut close) = (false, false);
        let mut tab = None;
        let mut choice = None;
        let modal = dialog("duplicates-dialog").show(&ctx, |ui| {
            ui.set_width(760.0_f32.min(ctx.content_rect().width() - 80.0));
            let tabs;
            (tabs, tab) = self.draw_tabs(ui);
            ui.label(
                RichText::new("Keep the copy with the latest save, or choose another one.")
                    .color(MUTED),
            );
            ui.add_space(4.0);
            let height = (ctx.content_rect().height() - 330.0).clamp(150.0, 380.0);
            if self.tidy.copies.is_empty() {
                ui.add_space(24.0);
                let text = if self.scan.is_some() {
                    "Still looking for games."
                } else {
                    "There are no duplicates."
                };
                ui.vertical_centered(|ui| ui.label(text));
                ui.add_space(24.0);
            } else {
                ScrollArea::vertical()
                    .max_height(height)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        for i in 0..self.tidy.copies.len() {
                            if let Some(keep) = self.draw_copies(ui, i, now) {
                                choice = Some((i, keep));
                            }
                            ui.add_space(8.0);
                        }
                    });
            }
            ui.add_space(4.0);
            let unwanted = self.unwanted();
            let count = unwanted.len();
            let size: u64 = unwanted.iter().map(|(g, _)| self.games[*g].size).sum();
            let (read, total) = self.tidy.read;
            let summary = if self.tidy.reading.is_some() {
                format!("Looking inside the saves, {read} of {total}")
            } else if count == 0 {
                "Nothing will be removed.".into()
            } else {
                format!("{} go to the Trash together with their saves.", bytes(size))
            };
            ui.label(RichText::new(summary).color(MUTED));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let label = format!("Move {count} {} to the Trash", plural(count, "game"));
                // Whether a save is empty changes what should be kept.
                let ready = count > 0 && self.scan.is_none() && self.tidy.reading.is_none();
                let button = ui.add_enabled(ready, primary(&label));
                apply = button.clicked();
                let done = ui.button("Close");
                close = done.clicked();
                self.stop(ui, &done, Zone::Dialog);
                self.stop(ui, &button, Zone::Dialog);
            });
            for button in tabs {
                self.stop(ui, &button, Zone::Dialog);
            }
        });
        if let Some((copies, keep)) = choice {
            self.tidy.copies[copies].keep = keep;
        }
        if let Some(tab) = tab {
            self.open_tidy(tab);
        } else if apply {
            self.discard_duplicates(&ctx);
        }
        if close || modal.should_close() {
            self.leave_dialog();
        }
    }

    /// Returns the new choice, if one was made.
    fn draw_copies(&mut self, ui: &mut Ui, index: usize, now: u64) -> Option<Option<usize>> {
        let Copies { group, keep } = &self.tidy.copies[index];
        let (group, keep) = (group.clone(), *keep);
        let mut choice = None;
        let first = &self.games[group.games[0]];
        let kind = match group.kind {
            Kind::SameDump => "Same header and size",
            Kind::OtherVersion => "Same game, but the files differ",
            Kind::OtherRegion => "Same game for different regions",
        };
        let title = first.title(self.config.language);
        let mut all = None;
        ui.push_id(("copies", index), |ui| {
            row(ui, &title, RichText::new(kind).color(MUTED), 150.0, |ui| {
                let button = option("Keep all", keep.is_none());
                all = Some(ui.add(button.min_size(vec2(140.0, 34.0))));
            });
        });
        if let Some(all) = all {
            self.stop(ui, &all, Zone::Dialog);
            if all.clicked() {
                choice = Some(None);
            }
        }
        let kept_progress = keep.map(|k| self.progress(&self.games[k]));
        for (place, id) in group.games.iter().enumerate() {
            let game = &self.games[*id];
            let progress = self.progress(game);
            let save = match (&game.save, progress) {
                (None, _) => "No save".to_owned(),
                (_, None) => "Empty save".to_owned(),
                (_, Some(time)) => format!("Save from {}", ago(now, time)),
            };
            let mut detail = format!("{save}   {}", bytes(game.size));
            if group.kind == Kind::OtherRegion {
                detail += &format!("   {}", game.info.region());
            }
            if game.info.health != crate::nds::Health::Ok {
                detail += "   Damaged";
            }
            if place == 0 {
                detail += "   Suggested";
            }
            let mut color = MUTED;
            if keep.is_some_and(|k| k != *id) && kept_progress.is_some_and(|k| progress > k) {
                detail += "   This save is newer than the one you keep";
                color = WARN;
            }
            let path = self
                .root
                .as_ref()
                .and_then(|r| game.path.strip_prefix(r).ok())
                .unwrap_or(&game.path);
            let name = path.display().to_string();
            let (label, chosen) = match keep {
                Some(k) if k == *id => ("Keep", true),
                Some(_) => ("To the Trash", false),
                None => ("Keep only this", false),
            };
            let mut response = None;
            ui.push_id(("copy", index, place), |ui| {
                ui.horizontal(|ui| {
                    ui.add_space(18.0);
                    let detail = RichText::new(detail).color(color);
                    row(ui, &name, detail, 150.0, |ui| {
                        let button = option(label, chosen);
                        response = Some(ui.add(button.min_size(vec2(140.0, 34.0))));
                    });
                });
            });
            if let Some(response) = response {
                self.stop(ui, &response, Zone::Dialog);
                if response.clicked() {
                    choice = Some(Some(*id));
                }
            }
        }
        choice
    }
}
