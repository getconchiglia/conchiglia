//! The round buttons above the games, and the line below them.

use std::path::Path;

use egui::{
    Align, Align2, Color32, CursorIcon, FontId, Id, Key, Layout, Rect, Role, Sense, Stroke,
    TextEdit, Ui, Vec2, WidgetInfo, pos2, vec2,
};

use super::hints::{self, Cap, Hint};
use super::menu::Command;
use super::pad::{SEARCH_FIELD, Zone};
use super::theme::{self, Look, MUTED, Sign, TEXT, WARN};
use super::views::{pressed_amount, region};
use super::{App, Dialog};
use crate::cloud::Tell;
use crate::library::SortMode;
use crate::nds::Console;
use crate::update::State;

pub const HEIGHT: f32 = 44.0;
pub const FOOTER: f32 = 44.0;
const SIDE: f32 = 40.0;
const PITCH: f32 = 49.0;
/// Between those of the library and those of the consoles.
const APART: f32 = 16.0;
const SEARCH: f32 = 230.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tool {
    Games(Console),
    Sort,
    Sync,
    Details,
    Tidy,
    Folder,
    Settings,
    /// Only while there is a new version.
    Update,
}

const TOOLS: [Tool; 7] = [
    Tool::Games(Console::Ds),
    Tool::Games(Console::Gba),
    Tool::Sort,
    Tool::Sync,
    Tool::Details,
    Tool::Tidy,
    Tool::Folder,
];

/// The key that comes with others in the shortcuts of this system.
pub const COMMAND: &str = if cfg!(target_os = "macos") {
    "Cmd"
} else {
    "Ctrl"
};

/// What follows an order when it is changed.
pub fn next_order(sort: SortMode) -> SortMode {
    match sort {
        SortMode::Title => SortMode::Recent,
        SortMode::Recent => SortMode::MostPlayed,
        SortMode::MostPlayed => SortMode::Title,
    }
}

pub fn order_name(sort: SortMode) -> &'static str {
    match sort {
        SortMode::Title => "A to Z",
        SortMode::Recent => "Last played",
        SortMode::MostPlayed => "Most played",
    }
}

impl App {
    pub(super) fn draw_tools(&mut self, ui: &mut Ui, rect: Rect) {
        let y = rect.center().y;
        let mut x = rect.min.x + SIDE / 2.0;
        let mut chosen = None;
        for tool in TOOLS {
            if tool == Tool::Sort {
                x += APART;
            }
            if self.draw_tool(ui, tool, pos2(x, y)) {
                chosen = Some(tool);
            }
            x += PITCH;
        }
        let last = rect.max.x - SIDE / 2.0;
        if self.draw_tool(ui, Tool::Settings, pos2(last, y)) {
            chosen = Some(Tool::Settings);
        }
        let mut right = last - SIDE / 2.0 - 14.0;
        if self.new_version().is_some() {
            if self.draw_tool(ui, Tool::Update, pos2(last - PITCH, y)) {
                chosen = Some(Tool::Update);
            }
            right -= PITCH;
        }
        let search = Rect::from_min_max(
            pos2((right - SEARCH).max(x), y - SIDE / 2.0),
            pos2(right, y + SIDE / 2.0),
        );
        self.draw_search(ui, search);
        if let Some(tool) = chosen {
            self.use_tool(&ui.ctx().clone(), tool);
        }
    }

    fn sign(&self, tool: Tool) -> Sign {
        match tool {
            Tool::Games(console) => Sign::Console(console),
            // The order that it changes to.
            Tool::Sort => match next_order(self.config.sort) {
                SortMode::Title => Sign::Order,
                SortMode::Recent => Sign::Clock,
                SortMode::MostPlayed => Sign::Bars,
            },
            Tool::Sync => Sign::Cloud,
            Tool::Details => Sign::Disk,
            Tool::Tidy => Sign::Pencil,
            Tool::Folder => Sign::Folder,
            Tool::Settings => Sign::Gear,
            Tool::Update => Sign::Update,
        }
    }

    fn tool_name(&self, tool: Tool) -> String {
        match tool {
            Tool::Games(console) => format!("{} games", console.name()),
            Tool::Sort => match next_order(self.config.sort) {
                SortMode::Title => "Sort by title".into(),
                SortMode::Recent => "Sort by last played".into(),
                SortMode::MostPlayed => "Sort by most played".into(),
            },
            Tool::Sync if self.cloud.is_some() => "Synchronizing…".into(),
            Tool::Sync if self.config.cloud.is_ready() => "Synchronize the saves".into(),
            Tool::Sync => "Connect to the cloud".into(),
            Tool::Details => "Saves and details".into(),
            Tool::Tidy if self.is_gba() => "Tidy up saves and duplicates".into(),
            Tool::Tidy => "Tidy up names, saves and duplicates".into(),
            Tool::Folder => "Open a folder".into(),
            Tool::Settings => "Settings".into(),
            Tool::Update => match self.updater.state() {
                State::Ready(ready) => format!("Update to {} and restart", ready.version),
                _ => "Download the new version".into(),
            },
        }
    }

    /// The key that does the same.
    fn tool_key(&self, tool: Tool) -> Option<String> {
        let key = match tool {
            Tool::Games(Console::Ds) => "D",
            Tool::Games(Console::Gba) => "G",
            Tool::Tidy if !self.is_gba() => "T",
            Tool::Folder => "O",
            Tool::Settings => ",",
            Tool::Details => return Some("Space".into()),
            Tool::Sort => {
                let number = match next_order(self.config.sort) {
                    SortMode::Title => "1",
                    SortMode::Recent => "2",
                    SortMode::MostPlayed => "3",
                };
                return Some(number.into());
            }
            Tool::Sync | Tool::Tidy | Tool::Update => return None,
        };
        Some(format!("{COMMAND} {key}"))
    }

    fn can_use(&self, tool: Tool) -> bool {
        match tool {
            Tool::Games(_) | Tool::Folder | Tool::Settings => true,
            Tool::Sort | Tool::Tidy => !self.games.is_empty(),
            // Closing the program would interrupt them.
            Tool::Sync | Tool::Update => self.cloud.is_none() && self.session.is_none(),
            Tool::Details => self.selected.is_some(),
        }
    }

    fn use_tool(&mut self, ctx: &egui::Context, tool: Tool) {
        match tool {
            Tool::Games(console) => {
                self.show_console(ctx, console);
                self.blur(ctx);
            }
            Tool::Sort => self.set_sort(next_order(self.config.sort)),
            Tool::Sync if self.config.cloud.is_ready() => self.sync_saves(Tell::Always),
            Tool::Sync => self.open_connect(),
            Tool::Details => self.details_open = !self.details_open,
            Tool::Tidy => self.open_tidy(Dialog::Rename),
            Tool::Folder => self.choose_folder(ctx),
            Tool::Settings => self.dialog = Dialog::Settings,
            Tool::Update => self.update(ctx),
        }
    }

    /// Returns whether it was clicked.
    fn draw_tool(&mut self, ui: &mut Ui, tool: Tool, center: egui::Pos2) -> bool {
        let name = self.tool_name(tool);
        let is_enabled = self.can_use(tool);
        let is_shown = match tool {
            Tool::Games(console) => self.config.console == console,
            Tool::Details => self.details_open && self.selected.is_some(),
            _ => false,
        };
        // It takes the space around it too, so that there are no gaps.
        let area = Rect::from_center_size(center, vec2(PITCH, HEIGHT));
        let id = Id::unique(("tool", format!("{tool:?}")));
        let sense = if is_enabled {
            Sense::click()
        } else {
            Sense::hover()
        };
        let mut response = ui.interact(area, id, sense);
        if is_enabled {
            response = response.on_hover_cursor(CursorIcon::PointingHand);
        }
        response.widget_info(|| WidgetInfo::selected(Role::Button, is_enabled, is_shown, &name));
        if is_enabled {
            self.stop_at(
                ui,
                &response,
                Rect::from_center_size(center, Vec2::splat(SIDE)),
                Zone::Top,
            );
        }

        let animate = |name, on, time| ui.ctx().animate_bool_with_time(id.with(name), on, time);
        let sign = self.sign(tool);
        let is_syncing = tool == Tool::Sync && self.cloud.is_some();
        let has_failed = matches!(self.cloud_status, Some((_, false)));
        let color = if tool == Tool::Sync && has_failed {
            WARN
        } else {
            sign.color()
        };
        let mut look = Look {
            shown: animate("shown", is_shown, 0.16),
            hover: animate("hover", response.hovered() && is_enabled, 0.12),
            press: pressed_amount(ui, &response),
            enabled: is_enabled || is_syncing,
        };
        if is_syncing {
            let time = ui.input(|i| i.time) as f32;
            look.hover = 0.5 - 0.5 * (time * 5.0).cos();
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(33));
        }
        theme::tool(ui.painter(), center, SIDE, sign, color, look);
        let is_pointed = response.hovered() && !self.pad.active;
        if is_pointed {
            let around = Rect::from_center_size(center, Vec2::splat(SIDE));
            theme::ring(ui.painter(), around, SIDE / 2.0, look.hover);
        }
        if is_pointed || self.pad.active && response.has_focus() {
            let layer = egui::LayerId::new(egui::Order::Tooltip, Id::unique("bubble"));
            let painter = ui.ctx().layer_painter(layer);
            let key = self.tool_key(tool).filter(|_| !self.pad.active);
            let at = pos2(center.x, area.max.y + 5.0);
            let screen = ui.ctx().content_rect();
            theme::bubble(&painter, screen, at, &name, key.as_deref());
        }
        is_enabled && response.clicked()
    }

    fn draw_search(&mut self, ui: &mut Ui, rect: Rect) {
        let radius = rect.height() / 2.0;
        theme::card(ui.painter(), rect, radius);
        let lens = pos2(rect.min.x + 21.0, rect.center().y - 1.0);
        let stroke = Stroke::new(2.2, MUTED);
        ui.painter().circle_stroke(lens, 5.5, stroke);
        ui.painter()
            .line_segment([lens + vec2(4.0, 4.0), lens + vec2(8.0, 8.0)], stroke);
        let is_searching = !self.query.is_empty();
        let end = rect.max.x - if is_searching { 38.0 } else { 14.0 };
        let field = Rect::from_min_max(pos2(rect.min.x + 37.0, rect.min.y), pos2(end, rect.max.y));
        let mut has_focus = false;
        region(ui, field, Layout::left_to_right(Align::Center), |ui| {
            let edit = TextEdit::singleline(&mut self.query)
                .id(Id::unique(SEARCH_FIELD))
                .hint_text(format!("Search   {COMMAND} F"))
                .align(Align2::LEFT_CENTER)
                .frame(egui::Frame::NONE)
                .desired_width(f32::INFINITY);
            let response = ui.add(edit);
            if std::mem::take(&mut self.focus_search) {
                response.request_focus();
            }
            if response.changed() {
                self.search_changed();
            }
            has_focus = response.has_focus();
            if has_focus && ui.input(|i| i.key_pressed(Key::ArrowDown)) {
                response.surrender_focus();
            }
        });
        if has_focus {
            theme::ring(ui.painter(), rect, radius, 1.0);
        }
        if is_searching {
            let center = pos2(rect.max.x - 21.0, rect.center().y);
            let area = Rect::from_center_size(center, Vec2::splat(30.0));
            let clear = ui
                .interact(area, Id::unique("clear-search"), Sense::click())
                .on_hover_cursor(CursorIcon::PointingHand);
            clear.widget_info(|| WidgetInfo::labeled(Role::Button, true, "Clear search"));
            let color = if clear.hovered() { TEXT } else { MUTED };
            let painter = ui.painter();
            painter.circle_filled(center, 9.0, color);
            for side in [-1.0, 1.0] {
                let arm = vec2(3.2, 3.2 * side);
                let stroke = Stroke::new(2.0, Color32::WHITE);
                painter.line_segment([center - arm, center + arm], stroke);
            }
            if clear.clicked() {
                self.query.clear();
                self.search_changed();
            }
        }
    }

    /// The line at the bottom: the folder, what the buttons do, and where the selected game
    /// is among the others.
    pub(super) fn draw_footer(&mut self, ui: &mut Ui, rect: Rect) {
        let painter = ui.painter();
        painter.hline(rect.x_range(), rect.min.y, Stroke::new(1.5, TEXT));
        let middle = rect.center().y + 1.0;
        const SIDES: f32 = 200.0;
        let write = |text: String, align: Align2, x: f32| {
            let font = FontId::proportional(13.0);
            let mut job = egui::text::LayoutJob::simple_singleline(text, font, MUTED);
            job.wrap = egui::text::TextWrapping::truncate_at_width(SIDES - 12.0);
            let galley = painter.layout_job(job);
            let place = align.anchor_size(pos2(x, middle), galley.size());
            painter.galley(place.min, galley, MUTED);
        };
        let folder = self.root.as_deref().and_then(Path::file_name);
        if let Some(folder) = folder {
            let folder = folder.to_string_lossy().into_owned();
            write(folder, Align2::LEFT_CENTER, rect.min.x + 2.0);
        }
        let at = self.order.iter().position(|i| Some(*i) == self.selected);
        if let Some(at) = at {
            let order = order_name(self.config.sort);
            let text = format!("{} / {} · {order}", at + 1, self.order.len());
            write(text, Align2::RIGHT_CENTER, rect.max.x - 2.0);
        }

        let zone = self.zone(ui.ctx());
        if matches!(zone, Zone::Dialog | Zone::Keyboard) {
            return;
        }
        let hints = self.hints(zone);
        let area = rect.shrink2(vec2(SIDES, 0.0)).translate(vec2(0.0, 1.0));
        let mut chosen = None;
        let places = hints::places(ui.painter(), area, &hints, self.pad.style);
        for (hint, place) in hints.into_iter().zip(places) {
            let mut lit = 0.0;
            if let Some(command) = hint.command.clone() {
                let id = Id::unique(("hint", hint.text));
                let response = ui
                    .interact(place, id, Sense::click())
                    .on_hover_cursor(CursorIcon::PointingHand);
                response.widget_info(|| WidgetInfo::labeled(Role::Button, true, hint.text));
                let is_lit = response.hovered();
                lit = ui.ctx().animate_bool_with_time(id, is_lit, 0.1);
                if response.clicked() {
                    chosen = Some(command);
                }
            }
            hints::draw(ui.painter(), place, &hint, self.pad.style, lit);
        }
        if let Some(command) = chosen {
            self.run(&ui.ctx().clone(), command);
        }
    }

    /// What can be done now, with the keyboard or with a controller. The first can be clicked.
    fn hints(&self, zone: Zone) -> Vec<Hint> {
        if self.pad.active {
            return self.pad_hints(zone);
        }
        let key = |key, text, command| Hint {
            cap: Cap::Key(key),
            text,
            command: Some(command),
        };
        if self.selected.is_none() {
            return Vec::new();
        }
        let details = if self.details_open {
            "Close details"
        } else {
            "Details"
        };
        let mut hints = Vec::new();
        if self.session.is_none() {
            hints.push(key("Enter", "Play", Command::Play));
        }
        hints.push(key("Space", details, Command::ToggleDetails));
        hints
    }

    /// Dialogs cover the usual hints, so theirs go on top of everything.
    pub(super) fn draw_dialog_hints(&self, ui: &Ui, rect: Rect) {
        let zone = self.zone(ui.ctx());
        if !self.pad.active || !matches!(zone, Zone::Dialog | Zone::Keyboard) {
            return;
        }
        let layer = egui::LayerId::new(egui::Order::Tooltip, Id::unique("dialog-hints"));
        let painter = ui.ctx().layer_painter(layer);
        let hints = self.pad_hints(zone);
        let places = hints::places(&painter, rect, &hints, self.pad.style);
        let Some((first, last)) = places.first().zip(places.last()) else {
            return;
        };
        let card = first.union(*last).expand2(vec2(10.0, 3.0));
        theme::card(&painter, card, card.height() / 2.0);
        for (hint, place) in hints.iter().zip(places) {
            hints::draw(&painter, place, hint, self.pad.style, 0.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_order_has_its_turn() {
        let first = SortMode::default();
        let second = next_order(first);
        let third = next_order(second);
        assert_eq!(next_order(third), first);
        assert!(first != second && second != third && third != first);
    }
}
