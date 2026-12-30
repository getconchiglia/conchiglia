//! The save slots: the list in the details of a game, and the questions before it starts.

use std::time::SystemTime;

use conchiglia_core::slots::{self, MAX_NAME, SLOTS, Slot};
use egui::text::{LayoutJob, TextWrapping};
use egui::{
    Align, Button, CursorIcon, FontId, Id, Key, Label, Layout, Response, RichText, Role,
    ScrollArea, Sense, Stroke, TextEdit, Ui, Vec2, WidgetInfo, pos2, vec2,
};

use super::pad::{SLOT_NAME_FIELD, Zone};
use super::theme::{self, ACCENT, GOOD, MUTED, TEXT, WARN};
use super::views::{ago, caption, dialog, primary};
use super::{App, Dialog, plural};
use crate::cloud::{Difference, Play};
use crate::library::{Game, has_twin, unix_seconds};
use crate::recognition::{Recognition, time_left};

const ROW_HEIGHT: f32 = 46.0;
const DIALOG_WIDTH: f32 = 460.0;

/// What the user has to decide, or at least to know.
pub enum Question {
    /// The save is another on the server.
    Differs(Play, Difference),
    /// It is not known whether it is, and why.
    Unknown(Play, String),
    /// There is no server that this version can work with, and why.
    Incompatible(String),
}

/// A name that is being typed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Naming {
    pub slot: u8,
    pub is_new: bool,
    /// Start the game with it.
    pub play: bool,
}

pub fn slot_name(slot: &Slot) -> String {
    match &slot.name {
        Some(name) => name.clone(),
        None => usual_name(slot.number),
    }
}

fn usual_name(slot: u8) -> String {
    match slot {
        0 => "Main".into(),
        number => format!("Slot {number}"),
    }
}

/// How old the progress in a slot is, here and on the server.
fn slot_status(slot: &Slot, now: u64) -> String {
    match (slot.here, slot.there) {
        (None, None) => "Empty".into(),
        (Some(here), None) => ago(now, here),
        (Some(here), Some(_)) if slot.is_shared => format!("{}, synchronized", ago(now, here)),
        (Some(here), Some(there)) => {
            let there = ago(now, there).to_lowercase();
            format!("{}, on the cloud {there}", ago(now, here))
        }
        (None, Some(there)) => format!("Only on the cloud, {}", ago(now, there).to_lowercase()),
    }
}

impl App {
    pub(super) fn ask(&mut self, question: Question) {
        self.question = Some(question);
        self.dialog = Dialog::Question;
    }

    /// The part of the details with the saves of the selected game.
    pub(super) fn draw_slots(&mut self, ui: &mut Ui, game: &Game) {
        if self.is_unknown(game) {
            return self.draw_recognition(ui, game);
        }
        let slots = match self.slots() {
            Some(slots) if slots.is_empty() => {
                if has_twin(game) {
                    caption(ui, "SAVE SLOTS");
                    let text = "There is a DS game with the same name in this folder, so nobody \
                                can tell whose the save is. Rename one of them to use slots and \
                                the cloud.";
                    ui.label(RichText::new(text).color(MUTED).small());
                }
                return;
            }
            Some(slots) => slots,
            None => {
                caption(ui, "SAVE SLOTS");
                let text = "They are in use until the game ends.";
                ui.label(RichText::new(text).color(MUTED).small());
                return;
            }
        };
        let is_free = self.session.is_none();
        let chosen = match &self.session {
            Some(session) if self.is_playing(game) => session.slot,
            _ => self.chosen_slot(game),
        };
        caption(ui, "SAVE SLOTS");
        ui.spacing_mut().item_spacing.y = 6.0;
        for slot in &slots {
            let row = slot_row(ui, slot, slot.number == chosen, is_free);
            self.stop(ui, &row, Zone::Details);
            if row.clicked() {
                self.choose_slot(game, slot.number);
            }
        }
        let Some(slot) = slots.iter().find(|s| s.number == chosen) else {
            return;
        };
        ui.horizontal(|ui| {
            let free = slots::free(&slots);
            let new = ui.add_enabled(is_free && free.is_some(), Button::new("New"));
            let new = new
                .on_hover_text("Start the game over without losing the other saves")
                .on_disabled_hover_text(format!("There are up to {SLOTS} slots"));
            self.stop(ui, &new, Zone::Details);
            if let Some(free) = free.filter(|_| new.clicked()) {
                self.type_name(free, true, false, "");
            }
            let rename = ui.add_enabled(is_free, Button::new("Rename"));
            self.stop(ui, &rename, Zone::Details);
            if rename.clicked() {
                self.type_name(chosen, false, false, slot.name.as_deref().unwrap_or(""));
            }
            let is_something = slot.is_used() || slot.name.is_some() || slot.number > 0;
            let delete = ui.add_enabled(is_free && is_something, Button::new("Delete"));
            self.stop(ui, &delete, Zone::Details);
            if delete.clicked() {
                self.dialog = Dialog::DeleteSlot(chosen);
            }
        });
    }

    /// Instead of the slots, as long as the game is being read.
    fn draw_recognition(&self, ui: &mut Ui, game: &Game) {
        let running = self.recognition.as_ref().filter(|r| r.game == game.path);
        let reading = running.and_then(Recognition::reading);
        let Some(reading) = reading.filter(|reading| reading.left.is_some()) else {
            return;
        };
        caption(ui, "SAVE SLOTS");
        let size = vec2(ui.available_width(), 8.0);
        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
        theme::progress_bar(ui.painter(), rect, reading.fraction());
        let text = format!(
            "Recognizing the game: {}. It is read whole to find its saves, only this first time.",
            time_left(&reading)
        );
        ui.label(RichText::new(text).color(MUTED).small());
    }

    fn type_name(&mut self, slot: u8, is_new: bool, play: bool, name: &str) {
        self.slot_text = name.to_owned();
        self.dialog = Dialog::NameSlot(Naming { slot, is_new, play });
    }

    /// Shows which game a dialog is about.
    fn draw_game_name(&self, ui: &mut Ui, slot: Option<&str>) {
        let title = self.selected().map(|g| g.title(self.config.language));
        let mut text = title.unwrap_or_default();
        if let Some(slot) = slot {
            text = format!("{text}, “{slot}”");
        }
        ui.add(Label::new(RichText::new(text).color(MUTED)).truncate());
    }

    pub(super) fn draw_choose_slot_dialog(&mut self, ui: &mut Ui) {
        let (Some(game), Some(slots)) = (self.selected().cloned(), self.slots()) else {
            self.dialog = Dialog::None;
            return;
        };
        let chosen = self.chosen_slot(&game);
        let mut play = None;
        let mut close = false;
        let modal = dialog("choose-slot-dialog").show(&ui.ctx().clone(), |ui| {
            ui.set_width(DIALOG_WIDTH);
            ui.heading("Which save?");
            self.draw_game_name(ui, None);
            ui.add_space(4.0);
            let mut rows = Vec::new();
            let height = ui.ctx().content_rect().height() - 260.0;
            ScrollArea::vertical().max_height(height).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 6.0;
                for slot in &slots {
                    let is_chosen = slot.number == chosen;
                    let row = slot_row(ui, slot, is_chosen, true);
                    if row.clicked() {
                        play = Some(slot.number);
                    }
                    if is_chosen {
                        // The first one gets the focus.
                        rows.insert(0, row);
                    } else {
                        rows.push(row);
                    }
                }
                for row in &rows {
                    self.stop(ui, row, Zone::Dialog);
                }
            });
            if let Some(first) = rows.first() {
                self.focus_at_first(first);
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if let Some(free) = slots::free(&slots) {
                    let new = ui
                        .button("New slot")
                        .on_hover_text("Start the game over without losing the other saves");
                    self.stop(ui, &new, Zone::Dialog);
                    if new.clicked() {
                        self.type_name(free, true, true, "");
                    }
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let cancel = ui.button("Cancel");
                    self.stop(ui, &cancel, Zone::Dialog);
                    close = cancel.clicked();
                });
            });
        });
        if let Some(slot) = play {
            self.dialog = Dialog::None;
            self.choose_slot(&game, slot);
            let game = game.path;
            self.compare_and_start(Play { game, slot });
        } else if close || modal.should_close() {
            self.dialog = Dialog::None;
        }
    }

    pub(super) fn draw_name_slot_dialog(&mut self, ui: &mut Ui, naming: Naming) {
        let (mut save, mut close) = (false, false);
        let modal = dialog("name-slot-dialog").show(&ui.ctx().clone(), |ui| {
            ui.set_width(DIALOG_WIDTH - 60.0);
            ui.heading(if naming.is_new {
                "New slot"
            } else {
                "Rename the slot"
            });
            self.draw_game_name(ui, None);
            ui.add_space(4.0);
            let field = TextEdit::singleline(&mut self.slot_text)
                .id(Id::unique(SLOT_NAME_FIELD))
                .hint_text(usual_name(naming.slot))
                .char_limit(MAX_NAME)
                .desired_width(f32::INFINITY)
                .margin(vec2(10.0, 7.0));
            let field = ui.add(field);
            self.focus_at_first(&field);
            save = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            if naming.is_new {
                let text = "The game starts over in it. The other saves stay as they are.";
                ui.label(RichText::new(text).color(MUTED).small());
            }
            ui.add_space(4.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let done = ui.add(primary(match naming {
                    Naming { play: true, .. } => "Create and play",
                    Naming { is_new: true, .. } => "Create",
                    _ => "Rename",
                }));
                save |= done.clicked();
                let cancel = ui.button("Cancel");
                close = cancel.clicked();
                for stop in [&field, &done, &cancel] {
                    self.stop(ui, stop, Zone::Dialog);
                }
            });
        });
        if save {
            self.dialog = Dialog::None;
            self.finish_naming(naming);
        } else if close || modal.should_close() {
            self.dialog = if naming.play {
                Dialog::ChooseSlot
            } else {
                Dialog::None
            };
        }
    }

    fn finish_naming(&mut self, naming: Naming) {
        let Some(game) = self.selected().cloned() else {
            return;
        };
        let Some(shared) = &game.shared_key else {
            return;
        };
        let key = slots::key(shared, naming.slot);
        let name = std::mem::take(&mut self.slot_text);
        if naming.is_new {
            self.choose_slot(&game, naming.slot);
        }
        if self.shared.names.get(&key).unwrap_or_default() != name.trim() {
            self.name_slot(key, &name);
        }
        if naming.play {
            let (game, slot) = (game.path, naming.slot);
            self.compare_and_start(Play { game, slot });
        }
    }

    pub(super) fn draw_delete_slot_dialog(&mut self, ui: &mut Ui, number: u8) {
        let slots = self.slots().unwrap_or_default();
        let Some(slot) = slots.into_iter().find(|s| s.number == number) else {
            self.dialog = Dialog::None;
            return;
        };
        let (mut delete, mut close) = (false, false);
        let modal = dialog("delete-slot-dialog").show(&ui.ctx().clone(), |ui| {
            ui.set_width(DIALOG_WIDTH);
            ui.heading("Delete this save?");
            self.draw_game_name(ui, Some(&slot_name(&slot)));
            let now = unix_seconds(SystemTime::now());
            ui.label(slot_status(&slot, now));
            ui.add_space(4.0);
            if slot.there.is_some() {
                let text = "It is deleted from the cloud and from your other devices too, \
                            unless one of them has gone on with it.";
                ui.add(Label::new(RichText::new(text).color(WARN)).wrap());
            }
            if slot.here.is_some() {
                let text = "A copy stays beside it, as .bak.";
                ui.label(RichText::new(text).color(MUTED));
            }
            ui.add_space(8.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let button = Button::new(RichText::new("Delete").color(WARN));
                let button = ui.add(button);
                delete = button.clicked();
                let cancel = ui.button("Cancel");
                close = cancel.clicked();
                // The harmless choice gets the focus.
                self.focus_at_first(&cancel);
                self.stop(ui, &cancel, Zone::Dialog);
                self.stop(ui, &button, Zone::Dialog);
            });
        });
        if delete {
            self.dialog = Dialog::None;
            self.delete_slot(number);
        } else if close || modal.should_close() {
            self.dialog = Dialog::None;
        }
    }

    pub(super) fn draw_question_dialog(&mut self, ui: &mut Ui) {
        match self.question.take() {
            None => self.dialog = Dialog::None,
            Some(Question::Differs(play, difference)) => {
                self.draw_difference(ui, play, difference);
            }
            Some(Question::Unknown(play, problem)) => self.draw_unknown(ui, play, problem),
            Some(Question::Incompatible(problem)) => self.draw_incompatible(ui, problem),
        }
    }

    fn draw_difference(&mut self, ui: &mut Ui, play: Play, difference: Difference) {
        let slots = self.slots().unwrap_or_default();
        let slot = slots.iter().filter(|_| slots.len() > 1);
        let slot = slot.into_iter().find(|s| s.number == play.slot);
        let slot = slot.map(slot_name);
        let mut answer = None;
        let modal = dialog("difference-dialog").show(&ui.ctx().clone(), |ui| {
            ui.set_width(DIALOG_WIDTH + 20.0);
            ui.heading("The save on the cloud is different");
            self.draw_game_name(ui, slot.as_deref());
            ui.add_space(4.0);
            let now = unix_seconds(SystemTime::now());
            let is_newer = difference.is_newer_here;
            for (place, date, stays) in [
                ("This computer", difference.here, is_newer),
                ("Cloud", difference.there, !is_newer),
            ] {
                let date = date.map_or("None".into(), |d| ago_in_detail(now, d));
                draw_side(ui, place, &date, stays);
            }
            ui.add_space(4.0);
            let text = match difference {
                _ if difference.there.is_none() && !is_newer => {
                    "It was deleted on another device. Synchronizing removes it from here \
                     too, and leaves a copy as .bak."
                }
                Difference {
                    is_conflict: true, ..
                } => {
                    "Both have changed since the last time. Synchronizing keeps the most \
                     recent one, and a copy of the other."
                }
                _ if is_newer => "Synchronizing sends the one on this computer to the cloud.",
                _ => "Synchronizing puts the one on the cloud on this computer.",
            };
            ui.add(Label::new(RichText::new(text).color(MUTED)).wrap());
            ui.add_space(8.0);
            answer = self.draw_answers(ui, Some("Synchronize and play"));
        });
        match answer {
            _ if modal.should_close() => self.dialog = Dialog::None,
            None => self.question = Some(Question::Differs(play, difference)),
            Some(answer) => self.answer(play, answer),
        }
    }

    fn draw_unknown(&mut self, ui: &mut Ui, play: Play, problem: String) {
        let mut answer = None;
        let modal = dialog("unknown-dialog").show(&ui.ctx().clone(), |ui| {
            ui.set_width(DIALOG_WIDTH);
            ui.heading("The save was not synchronized");
            self.draw_game_name(ui, None);
            ui.add_space(4.0);
            ui.add(Label::new(sentence(&problem)).wrap());
            let text = "If you have played on another device, that progress may be missing here.";
            ui.add(Label::new(RichText::new(text).color(MUTED)).wrap());
            ui.add_space(8.0);
            answer = self.draw_answers(ui, None);
        });
        match answer {
            _ if modal.should_close() => self.dialog = Dialog::None,
            None => self.question = Some(Question::Unknown(play, problem)),
            Some(answer) => self.answer(play, answer),
        }
    }

    fn draw_incompatible(&mut self, ui: &mut Ui, problem: String) {
        let mut close = false;
        let modal = dialog("incompatible-dialog").show(&ui.ctx().clone(), |ui| {
            ui.set_width(DIALOG_WIDTH);
            ui.heading("The saves cannot be synchronized");
            ui.add_space(4.0);
            ui.add(Label::new(sentence(&problem)).wrap());
            let text = format!("Server: {}", self.config.cloud.url());
            ui.add(Label::new(RichText::new(text).color(MUTED)).truncate());
            let text = "Until that is solved, the saves stay on this computer.";
            ui.label(RichText::new(text).color(MUTED));
            ui.add_space(8.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let done = ui.add(primary("OK"));
                close = done.clicked();
                self.focus_at_first(&done);
                self.stop(ui, &done, Zone::Dialog);
            });
        });
        if close || modal.should_close() {
            self.dialog = Dialog::None;
        } else {
            self.question = Some(Question::Incompatible(problem));
        }
    }

    /// The buttons of a question before a game. `sync` is the one that comes first.
    fn draw_answers(&mut self, ui: &mut Ui, sync: Option<&str>) -> Option<Answer> {
        let mut answer = None;
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let mut buttons = Vec::new();
            let mut add = |button: Button<'static>, meaning| {
                let button = ui.add(button);
                if button.clicked() {
                    answer = Some(meaning);
                }
                buttons.push(button);
            };
            if let Some(sync) = sync {
                add(primary(sync), Answer::Sync);
                add(Button::new("Play anyway"), Answer::Play);
            } else {
                add(primary("Play anyway"), Answer::Play);
            }
            add(Button::new("Cancel"), Answer::Cancel);
            self.focus_at_first(&buttons[0]);
            for button in &buttons {
                self.stop(ui, button, Zone::Dialog);
            }
        });
        answer
    }

    fn answer(&mut self, play: Play, answer: Answer) {
        self.dialog = Dialog::None;
        match answer {
            Answer::Sync => self.sync_and_start(play),
            Answer::Play => drop(self.start_game(&play)),
            Answer::Cancel => {}
        }
    }

    /// Gives a widget the focus when its dialog opens, so that Enter works at once.
    fn focus_at_first(&self, widget: &Response) {
        if self.dialog_opened && !self.pad.active {
            widget.request_focus();
        }
    }
}

#[derive(Clone, Copy)]
enum Answer {
    Sync,
    Play,
    Cancel,
}

/// One of the two saves that differ. The one that stays is marked.
fn draw_side(ui: &mut Ui, place: &str, date: &str, stays: bool) {
    let size = vec2(ui.available_width(), 34.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let painter = ui.painter();
    let color = if stays { GOOD } else { MUTED };
    theme::choice(painter, rect, false, false);
    if stays {
        painter.circle_filled(rect.left_center() + vec2(18.0, 0.0), 4.5, GOOD);
    }
    let font = theme::bold(14.5);
    let text = painter.layout_no_wrap(place.to_owned(), font, TEXT);
    let y = rect.center().y - text.size().y / 2.0;
    painter.galley(pos2(rect.min.x + 34.0, y), text, TEXT);
    let font = FontId::proportional(14.5);
    let text = painter.layout_no_wrap(date.to_owned(), font, color);
    let at = pos2(
        rect.max.x - 14.0 - text.size().x,
        rect.center().y - text.size().y / 2.0,
    );
    painter.galley(at, text, color);
}

/// A slot to click on: its name, and below it how old its progress is.
fn slot_row(ui: &mut Ui, slot: &Slot, is_chosen: bool, is_enabled: bool) -> Response {
    let name = slot_name(slot);
    let status = slot_status(slot, unix_seconds(SystemTime::now()));
    let row = |ui: &mut Ui| {
        let size = vec2(ui.available_width(), ROW_HEIGHT);
        ui.allocate_exact_size(size, Sense::click())
    };
    let id = ("slot", slot.number);
    let (rect, response) = ui
        .push_id(id, |ui| ui.add_enabled_ui(is_enabled, row).inner)
        .inner;
    let response = response.on_hover_cursor(CursorIcon::PointingHand);
    response.widget_info(|| {
        let label = format!("{name}, {status}");
        WidgetInfo::selected(Role::RadioButton, is_enabled, is_chosen, label)
    });

    let painter = ui.painter();
    let is_lit = response.hovered() || response.has_focus();
    theme::choice(painter, rect, is_lit, is_chosen || response.has_focus());
    let center = rect.left_center() + vec2(18.0, 0.0);
    painter.circle_stroke(center, 6.5, Stroke::new(1.5, MUTED));
    if is_chosen {
        painter.circle_filled(center, 3.5, ACCENT);
    }

    let line = |text, font, color| {
        let mut job = LayoutJob::simple_singleline(text, font, color);
        job.wrap = TextWrapping::truncate_at_width(rect.width() - 48.0);
        painter.layout_job(job)
    };
    let name = line(name, theme::bold(14.5), TEXT);
    let status = line(status, FontId::proportional(12.0), MUTED);
    let height = name.size().y + status.size().y;
    let at = pos2(rect.min.x + 36.0, rect.center().y - height / 2.0);
    let below = at + Vec2::new(0.0, name.size().y);
    painter.galley(at, name, TEXT);
    painter.galley(below, status, MUTED);
    response
}

/// Like [`ago`], but fine enough to tell two saves apart.
fn ago_in_detail(now: u64, then: u64) -> String {
    let seconds = now.saturating_sub(then);
    let unit = |count: u64, noun| format!("{count} {}", plural(count as usize, noun));
    let (minutes, hours, days) = (seconds / 60, seconds / 3600, seconds / 86_400);
    match seconds {
        0..5 => "Just now".into(),
        5..60 => format!("{} ago", unit(seconds, "second")),
        60..3600 => format!("{} ago", unit(minutes, "minute")),
        3600..86_400 => {
            let (hours, minutes) = (unit(hours, "hour"), unit(minutes % 60, "minute"));
            format!("{hours} and {minutes} ago")
        }
        86_400..2_592_000 => {
            let (days, hours) = (unit(days, "day"), unit(hours % 24, "hour"));
            format!("{days} and {hours} ago")
        }
        _ => format!("{} ago", unit(days, "day")),
    }
}

/// Problems are worded to follow a colon.
pub fn sentence(text: &str) -> String {
    let mut letters = text.chars();
    let first = letters.next().map(|c| c.to_uppercase().to_string());
    let end = if text.ends_with('.') { "" } else { "." };
    format!("{}{}{end}", first.unwrap_or_default(), letters.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn describes_slots() {
        let mut slot = Slot {
            number: 2,
            key: "nds:A.2".into(),
            name: None,
            path: "saves/a.sav2".into(),
            here: None,
            there: None,
            is_shared: false,
        };
        let now = 1_000_000;
        assert_eq!(slot_name(&slot), "Slot 2");
        assert_eq!(slot_status(&slot, now), "Empty");
        slot.there = Some(now - 7200);
        assert_eq!(slot_status(&slot, now), "Only on the cloud, 2 hours ago");
        slot.here = Some(now);
        assert_eq!(
            slot_status(&slot, now),
            "Just now, on the cloud 2 hours ago"
        );
        slot.is_shared = true;
        slot.name = Some("Second".into());
        assert_eq!(slot_status(&slot, now), "Just now, synchronized");
        assert_eq!(slot_name(&slot), "Second");
        slot.there = None;
        assert_eq!(slot_status(&slot, now), "Just now");
        assert_eq!(sentence("the server is gone"), "The server is gone.");
        assert_eq!(ago_in_detail(3, 0), "Just now");
        assert_eq!(ago_in_detail(61, 0), "1 minute ago");
        assert_eq!(ago_in_detail(7300, 0), "2 hours and 1 minute ago");
        assert_eq!(ago_in_detail(90_000, 0), "1 day and 1 hour ago");
    }
}
