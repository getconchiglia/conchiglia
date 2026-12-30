use std::path::Path;
use std::time::{Duration, SystemTime};

use egui::{
    Align, Button, Color32, CursorIcon, FontId, Id, Key, Label, Layout, Rect, RichText, Role,
    ScrollArea, Sense, TextEdit, Ui, UiBuilder, Vec2, WidgetInfo, pos2, vec2,
};

use super::pad::{FILE_NAME_FIELD, LANGUAGE_BOX, TEMPLATE_FIELD, VOLUME_SLIDER, Zone};
use super::slots::sentence;
use super::theme::{self, ACCENT, CARD_RADIUS, GOOD, MUTED, TEXT, TILE_RADIUS, WARN};
use super::{App, CoverState, Dialog, plural, tools};
use crate::cloud::Tell;
use crate::covers;
use crate::emulator;
use crate::library::{Game, unix_seconds};
use crate::nds::{Console, Health, Language};
use crate::rename::{self, Status};
use crate::sound::Sound;
use crate::update::{State, Version};

const MARGIN: f32 = 18.0;
const MENU_HEIGHT: f32 = 32.0;
const TITLE_HEIGHT: f32 = 58.0;
const DETAILS_WIDTH: f32 = 330.0;
const TILE_WIDTH: f32 = 146.0;
const TILE_GAP: f32 = 16.0;
/// Proportions of DS box art as served by GameTDB.
const COVER_ASPECT: f32 = 400.0 / 352.0;
/// Behind the windows.
const VEIL: Color32 = Color32::from_rgba_unmultiplied_const(52, 56, 72, 130);

impl App {
    pub(super) fn draw(&mut self, ui: &mut Ui) {
        self.dialog_opened = self.dialog != self.dialog_before;
        self.dialog_before = self.dialog;
        let screen = ui.max_rect();
        theme::paper(ui.painter(), screen);
        let mut area = screen.shrink2(vec2(MARGIN, 0.0));
        area.min.y += 14.0;
        if self.window_menu {
            let bar = Rect::from_min_size(screen.min, vec2(screen.width(), MENU_HEIGHT));
            ui.painter().rect_filled(bar, 0.0, Color32::WHITE);
            let inner = bar.shrink2(vec2(MARGIN - 6.0, 2.0));
            region(ui, inner, Layout::left_to_right(Align::Center), |ui| {
                self.draw_window_menu(ui);
            });
            area.min.y = bar.max.y + 12.0;
        }
        let tools = Rect::from_min_size(area.min, vec2(area.width(), tools::HEIGHT));
        let footer = Rect::from_min_max(pos2(area.min.x, area.max.y - tools::FOOTER), area.max);
        let mut content = Rect::from_min_max(
            pos2(area.min.x, tools.max.y + 14.0),
            pos2(area.max.x, footer.min.y),
        );

        let open = self.details_open && self.selected.is_some();
        let slide = ui
            .ctx()
            .animate_bool_with_time(Id::unique("details"), open, 0.18);
        if slide > 0.0 {
            let left = content.max.x - DETAILS_WIDTH * slide;
            let panel = Rect::from_min_size(
                pos2(left, content.min.y),
                vec2(DETAILS_WIDTH, content.height() - 14.0),
            );
            content.max.x = left - TILE_GAP * slide;
            self.draw_details(ui, panel, slide);
        }

        let (title, library) = content.split_top_bottom_at_y(content.min.y + TITLE_HEIGHT);
        self.draw_library(ui, library);
        self.draw_title(ui, title);
        self.draw_tools(ui, tools);
        self.draw_footer(ui, footer);
        match self.dialog {
            Dialog::None => {}
            Dialog::Rename => self.draw_rename_dialog(ui),
            Dialog::Saves => self.draw_saves_dialog(ui),
            Dialog::Duplicates => self.draw_duplicates_dialog(ui),
            Dialog::Settings => self.draw_settings_dialog(ui),
            Dialog::Connect => self.draw_connect_dialog(ui),
            Dialog::Shortcuts => self.draw_shortcuts_dialog(ui),
            Dialog::Folders => self.draw_folders_dialog(ui),
            Dialog::ChooseSlot => self.draw_choose_slot_dialog(ui),
            Dialog::NameSlot(naming) => self.draw_name_slot_dialog(ui, naming),
            Dialog::DeleteSlot(slot) => self.draw_delete_slot_dialog(ui, slot),
            Dialog::Question => self.draw_question_dialog(ui),
        }
        self.draw_keyboard(ui);
        self.draw_dialog_hints(ui, footer);
        self.draw_toast(ui, screen);
    }

    /// The selected game, in large letters.
    fn draw_title(&self, ui: &Ui, rect: Rect) {
        let Some(game) = self.selected() else {
            return;
        };
        let painter = ui.painter();
        let line = |text: String, font, color| {
            let mut job = egui::text::LayoutJob::simple_singleline(text, font, color);
            job.wrap = egui::text::TextWrapping::truncate_at_width(rect.width());
            painter.layout_job(job)
        };
        let title = line(game.title(self.config.language), theme::bold(25.0), TEXT);
        let mut y = rect.min.y;
        let height = title.size().y;
        painter.galley(pos2(rect.min.x, y), title, TEXT);
        y += height + 1.0;

        let now = unix_seconds(SystemTime::now());
        let played = match game.last_played(&self.stats) {
            Some(then) => format!("Played {}", ago(now, then).to_lowercase()),
            None => "Never played".into(),
        };
        let publisher = game.info.publisher(self.config.language);
        let about = publisher.map_or(played.clone(), |p| format!("{p} · {played}"));
        let (state, color) = match game.info.health {
            _ if self.is_playing(game) => ("Playing", GOOD),
            Health::BadHeader => ("Damaged header", WARN),
            Health::Truncated => ("Incomplete file", WARN),
            Health::Ok if game.save.is_some() => ("Saved", GOOD),
            Health::Ok => ("No save yet", MUTED),
        };
        let about = line(about, FontId::proportional(14.0), MUTED);
        let state = line(state.to_owned(), theme::bold(14.0), color);
        let middle = y + about.size().y / 2.0;
        let dot = pos2(rect.min.x + about.size().x + 20.0, middle);
        painter.galley(pos2(rect.min.x, y), about, MUTED);
        painter.circle_filled(dot, 4.0, color);
        painter.galley(
            pos2(dot.x + 10.0, middle - state.size().y / 2.0),
            state,
            color,
        );
    }

    fn draw_library(&mut self, ui: &mut Ui, rect: Rect) {
        let rect = self.draw_scan_status(ui, rect);
        if self.order.is_empty() {
            self.draw_empty(ui, rect);
            return;
        }
        // The tiles begin where everything else does, with room around them for the ring.
        let inner = rect.expand2(vec2(TILE_GAP, 0.0));
        region(ui, inner, Layout::top_down(Align::Min), |ui| {
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            let width = inner.width() - 2.0 * TILE_GAP;
            self.columns = (((width + TILE_GAP) / (TILE_WIDTH + TILE_GAP)) as usize).max(1);
            let tile_width = (width - TILE_GAP * (self.columns - 1) as f32) / self.columns as f32;
            let inside = tile_width - 2.0 * theme::FRAME;
            let tile = vec2(tile_width, inside / COVER_ASPECT + 2.0 * theme::FRAME);
            let row_height = tile.y + TILE_GAP;
            // Files detected but not read yet hold their place in the grid.
            let waiting = match &self.scan {
                Some(scan) if scan.incoming.is_none() && self.query.is_empty() => {
                    (scan.progress.found - scan.progress.unreadable)
                        .saturating_sub(self.order.len())
                }
                _ => 0,
            };
            let slots = self.order.len() + waiting;
            let rows = slots.div_ceil(self.columns);

            ScrollArea::vertical()
                .auto_shrink(false)
                .show_viewport(ui, |ui, viewport| {
                    ui.set_height(rows as f32 * row_height + TILE_GAP);
                    let origin = ui.max_rect().min + Vec2::splat(TILE_GAP);
                    let tile_at = |position: usize| {
                        let (row, column) = (position / self.columns, position % self.columns);
                        let offset =
                            vec2(column as f32 * (tile.x + TILE_GAP), row as f32 * row_height);
                        Rect::from_min_size(origin + offset, tile)
                    };
                    if std::mem::take(&mut self.scroll_to_selected)
                        && let Some(at) = self.order.iter().position(|i| Some(*i) == self.selected)
                    {
                        ui.scroll_to_rect(tile_at(at).expand(TILE_GAP), None);
                    }
                    // Only the visible rows are laid out and painted.
                    let first = (viewport.min.y / row_height).floor().max(0.0) as usize;
                    let last = (viewport.max.y / row_height).ceil() as usize + 1;
                    let visible: Vec<_> = (first * self.columns
                        ..(last * self.columns).min(self.order.len()))
                        .map(|at| (self.order[at], tile_at(at)))
                        .collect();
                    let time = ui.input(|i| i.time);
                    let hidden = self.order.len().max(first * self.columns);
                    for at in hidden..(last * self.columns).min(slots) {
                        super::loading::placeholder(ui.painter(), tile_at(at), at, time);
                    }
                    // The selected tile goes last so its ring is on top.
                    let (front, back): (Vec<_>, Vec<_>) = visible
                        .into_iter()
                        .partition(|(i, _)| Some(*i) == self.selected);
                    for (index, rect) in back.into_iter().chain(front) {
                        self.draw_arriving_tile(ui, index, rect);
                    }
                });
        });
        // What scrolls away does not end abruptly.
        let edge = vec2(inner.width(), 12.0);
        let above = Rect::from_min_size(inner.min, edge);
        theme::fade(ui.painter(), above, true);
        let below = Rect::from_min_size(inner.left_bottom() - vec2(0.0, edge.y), edge);
        theme::fade(ui.painter(), below, false);
    }

    /// Lets a tile that was just loaded grow and fade into place.
    fn draw_arriving_tile(&mut self, ui: &mut Ui, index: usize, rect: Rect) {
        const DURATION: f32 = 0.28;
        let age = self
            .births
            .get(index)
            .map_or(DURATION, |b| b.elapsed().as_secs_f32());
        if age >= DURATION {
            self.draw_tile(ui, index, rect);
            return;
        }
        ui.ctx().request_repaint();
        let progress = egui::emath::easing::cubic_out(age / DURATION);
        let mut child = ui.new_child(UiBuilder::new().max_rect(rect));
        child.multiply_opacity(progress);
        let rect = Rect::from_center_size(rect.center(), rect.size() * (0.8 + 0.2 * progress));
        self.draw_tile(&mut child, index, rect);
    }

    fn draw_tile(&mut self, ui: &mut Ui, index: usize, rect: Rect) {
        let id = Id::unique(("tile", &self.games[index].path));
        let response = ui
            .interact(rect, id, Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        let title = self.games[index].title(self.config.language);
        response.widget_info(|| WidgetInfo::labeled(Role::Button, true, &title));
        if self.selected == Some(index) {
            self.pad.above = Some(rect.center().x);
        }
        if response.clicked() || response.secondary_clicked() {
            if self.selected != Some(index) {
                self.cue(Sound::Move);
            }
            self.select(Some(index));
        }
        if response.double_clicked() {
            self.play();
        } else if response.secondary_clicked() {
            self.details_open = true;
        }

        let selected = self.selected == Some(index);
        let focus = ui
            .ctx()
            .animate_bool_with_time(id.with("focus"), selected, 0.14);
        let hover = ui
            .ctx()
            .animate_bool_with_time(id.with("hover"), response.hovered(), 0.1);
        // Tiles rise under the pointer and give way when pressed.
        let press = pressed_amount(ui, &response);
        let rect = rect.expand(3.0 * focus.max(hover * 0.6) - 5.0 * press);
        self.paint_cover(ui, index, rect, &title);
        theme::ring(ui.painter(), rect, TILE_RADIUS, focus);
        if response.hovered() && !selected && !self.pad.active {
            // The title of the selected one is above.
            let layer = egui::LayerId::new(egui::Order::Tooltip, Id::unique("bubble"));
            let painter = ui.ctx().layer_painter(layer);
            let at = pos2(rect.center().x, rect.max.y - 14.0);
            theme::bubble(&painter, ui.ctx().content_rect(), at, &title, None);
        }

        let running = self.is_playing(&self.games[index]);
        if running {
            badge(ui, rect, "PLAYING", GOOD);
        } else if self.is_starting(&self.games[index].path) {
            badge(ui, rect, "CHECKING THE SAVE", GOOD);
        } else if self.games[index].info.health != Health::Ok {
            badge(ui, rect, "CHECK", WARN);
        }
    }

    /// A game in its frame, with its cover if there is one. Otherwise it has the icon of the
    /// ROM or, on the GBA, a cartridge, with the title below.
    fn paint_cover(&mut self, ui: &Ui, index: usize, rect: Rect, title: &str) {
        let painter = ui.painter();
        theme::frame(painter, rect);
        let (rect, radius) = (rect.shrink(theme::FRAME), TILE_RADIUS - theme::FRAME);
        if let Some(cover) = self.cover(ui.ctx(), index) {
            let mut fitted = rect;
            let aspect = cover.aspect_ratio();
            if aspect > rect.aspect_ratio() * 1.05 {
                fitted = Rect::from_center_size(
                    rect.center(),
                    vec2(rect.width(), rect.width() / aspect),
                );
            } else if aspect < rect.aspect_ratio() / 1.05 {
                fitted = Rect::from_center_size(
                    rect.center(),
                    vec2(rect.height() * aspect, rect.height()),
                );
            }
            let radius = if fitted == rect { radius } else { 0.0 };
            theme::image(painter, fitted, radius, cover.id(), Color32::WHITE);
            return;
        }
        // Without a title there is more room.
        let (share, above) = if title.is_empty() {
            (0.8, 0.0)
        } else {
            (0.56, 0.13)
        };
        let size = (rect.height() * share / 32.0).max(1.0).floor() * 32.0;
        let center = rect.center() - vec2(0.0, rect.height() * above);
        let mut ink = TEXT;
        if let Some(icon) = self.icon(ui.ctx(), index) {
            let area = Rect::from_center_size(center, Vec2::splat(size));
            theme::image(painter, area, 6.0, icon.id(), Color32::WHITE);
        } else if self.games[index].is_gba() {
            theme::cartridge(painter, rect, radius, center, &self.games[index].stem());
            ink = Color32::WHITE;
        }
        let font = theme::bold(12.0);
        let width = rect.width() - 14.0;
        let mut job = egui::text::LayoutJob::simple(title.to_owned(), font, ink, width);
        job.wrap.max_rows = 2;
        job.halign = Align::Center;
        let galley = painter.layout_job(job);
        let y = (center.y + size / 2.0 + 4.0).min(rect.max.y - galley.size().y - 5.0);
        painter.galley(pos2(rect.center().x, y), galley, ink);
    }

    fn draw_empty(&mut self, ui: &mut Ui, rect: Rect) {
        if self.scan.is_some() && self.query.is_empty() {
            self.draw_searching(ui, rect);
            return;
        }
        let console = self.config.console.name();
        let (title, detail) = if let Some(error) = &self.scan_error {
            ("This folder cannot be opened", error.clone())
        } else if self.root.is_none() {
            let is_new = Console::ALL
                .iter()
                .all(|c| self.config.place(*c).last_folder.is_none());
            (
                if is_new {
                    "Welcome to Conchiglia"
                } else {
                    "No folder yet"
                },
                format!("Open the folder where you keep your {console} games."),
            )
        } else if !self.query.is_empty() {
            (
                "Nothing found",
                format!("No game matches “{}”.", self.query),
            )
        } else if self.hidden > 0 {
            (
                "No games here",
                "There is only homebrew, which you can show in the settings.".into(),
            )
        } else {
            (
                "No games here",
                match self.config.console {
                    Console::Ds => "There are no .nds files in this folder.".into(),
                    Console::Gba => "There are no .gba files in this folder.".into(),
                },
            )
        };
        let area = Rect::from_center_size(rect.center(), vec2(rect.width() - 40.0, 150.0));
        region(ui, area, Layout::top_down(Align::Center), |ui| {
            ui.heading(title);
            ui.label(RichText::new(detail).color(MUTED));
            ui.add_space(10.0);
            if self.query.is_empty() && ui.add(primary("Open folder")).clicked() {
                self.choose_folder(&ui.ctx().clone());
            }
        });
    }

    fn draw_details(&mut self, ui: &mut Ui, rect: Rect, opacity: f32) {
        let Some(index) = self.selected else {
            return;
        };
        let game = self.games[index].clone();
        let ctx = ui.ctx().clone();
        ui.scope(|ui| {
            ui.set_opacity(opacity);
            theme::card(ui.painter(), rect, CARD_RADIUS);
            region(ui, rect.shrink(16.0), Layout::top_down(Align::Min), |ui| {
                ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                    let width = ui.available_width();
                    let size = vec2(170.0 * COVER_ASPECT, 170.0);
                    let (row, _) = ui.allocate_exact_size(vec2(width, size.y), Sense::hover());
                    let cover = Rect::from_center_size(row.center(), size);
                    self.paint_cover(ui, index, cover, "");
                    ui.add_space(8.0);

                    let running = self.session.is_some();
                    let starting = self.is_starting(&game.path);
                    let play = primary(match (running, starting) {
                        (true, _) => "Game running",
                        (_, true) => "Checking the save…",
                        _ => "Play",
                    });
                    let play = ui
                        .add_enabled_ui(!running && !starting, |ui| {
                            ui.add_sized([width, 38.0], play)
                        })
                        .inner;
                    self.stop(ui, &play, Zone::Details);
                    if play.clicked() {
                        self.play();
                    }
                    ui.add_space(4.0);
                    ui.scope(|ui| self.draw_slots(ui, &game));
                    ui.add_space(6.0);
                    ui.scope(|ui| self.draw_facts(ui, &game));
                    ui.add_space(6.0);

                    if game.save.is_none() && !self.tidy.spare.is_empty() {
                        let find = ui.button("Find its save");
                        self.stop(ui, &find, Zone::Details);
                        if find.clicked() {
                            self.open_tidy(Dialog::Saves);
                        }
                        ui.add_space(6.0);
                    }

                    caption(ui, "FILE NAME");
                    let edit = ui.add(
                        TextEdit::singleline(&mut self.rename_text)
                            .id(Id::unique(FILE_NAME_FIELD))
                            .desired_width(width)
                            .margin(vec2(10.0, 7.0)),
                    );
                    self.stop(ui, &edit, Zone::Details);
                    let confirmed = edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                    ui.horizontal(|ui| {
                        // GBA games do not say their title.
                        if !game.is_gba() {
                            let suggest = ui.button("Suggest");
                            self.stop(ui, &suggest, Zone::Details);
                            if suggest.clicked() {
                                self.rename_text = self.suggested_name().unwrap_or_default();
                            }
                        }
                        let wanted = rename::sanitize(&self.rename_text);
                        let changed = wanted != game.stem();
                        let button = ui.add_enabled(changed, Button::new("Rename"));
                        self.stop(ui, &button, Zone::Details);
                        let clicked = button.clicked();
                        if changed && (clicked || confirmed) {
                            let plan = rename::plan_one(&game.path, &wanted);
                            if plan.status == Status::Conflict {
                                self.error("Another file already has this name".into());
                            } else {
                                self.apply_plans(&ctx, &[plan]);
                            }
                        }
                    });
                    ui.add_space(6.0);

                    caption(ui, "COVER");
                    ui.horizontal(|ui| {
                        let choose = ui.button("Choose image");
                        self.stop(ui, &choose, Zone::Details);
                        if choose.clicked() {
                            self.choose_cover();
                        }
                        let custom = covers::has_custom(&self.covers_dir(), &game.key());
                        if custom {
                            let reset = ui.button("Reset");
                            self.stop(ui, &reset, Zone::Details);
                            if reset.clicked() {
                                self.reset_cover();
                            }
                        }
                    });
                });
            });
        });
    }

    /// What is not said above the games.
    fn draw_facts(&self, ui: &mut Ui, game: &Game) {
        let seconds = game.play_seconds(&self.stats);
        let code = &game.info.game_code;
        let save = game.save.as_ref();
        let facts = [
            ("Play time", (seconds > 0).then(|| duration(seconds))),
            ("Save", save.map(|s| bytes(s.size))),
            ("Region", Some(game.info.region().to_owned())),
            ("Game code", (!code.is_empty()).then(|| code.clone())),
            ("Size", Some(bytes(game.size))),
        ];
        ui.spacing_mut().item_spacing.y = 3.0;
        for (name, value) in facts {
            // What is not known only takes room.
            let Some(value) = value else {
                continue;
            };
            ui.horizontal(|ui| {
                ui.set_height(18.0);
                ui.label(RichText::new(name).color(MUTED));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(value);
                });
            });
        }
    }

    fn draw_rename_dialog(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let mut apply = false;
        let mut undo = false;
        let mut close = false;
        let mut tab = None;
        let modal = dialog("rename-dialog").show(&ctx, |ui| {
            ui.set_width(760.0_f32.min(ctx.content_rect().width() - 80.0));
            let tabs;
            (tabs, tab) = self.draw_tabs(ui);
            ui.label(
                RichText::new("Saves and save states are renamed along with their game.")
                    .color(MUTED),
            );
            let edit = TextEdit::singleline(&mut self.config.template)
                .id(Id::unique(TEMPLATE_FIELD))
                .desired_width(f32::INFINITY)
                .margin(vec2(10.0, 7.0));
            let edit = ui.add(edit);
            if edit.changed() {
                self.refresh_plans();
            }
            ui.label(
                RichText::new("{title}   {region}   {code}   {publisher}")
                    .color(MUTED)
                    .small(),
            );

            let count = |status| self.plans.iter().filter(|p| p.status == status).count();
            let (ready, unchanged, conflicts) = (
                count(Status::Ready),
                count(Status::Unchanged),
                count(Status::Conflict),
            );
            let shown: Vec<_> = self
                .plans
                .iter()
                .filter(|p| p.status != Status::Unchanged)
                .collect();
            let height = (ctx.content_rect().height() - 390.0).clamp(120.0, 340.0);
            if shown.is_empty() {
                ui.add_space(24.0);
                ui.vertical_centered(|ui| ui.label("Every file already has the right name."));
                ui.add_space(24.0);
            } else {
                ScrollArea::vertical()
                    .max_height(height)
                    .auto_shrink([false, true])
                    .show_rows(ui, 40.0, shown.len(), |ui, range| {
                        for plan in &shown[range] {
                            draw_plan(ui, plan);
                        }
                    });
            }
            ui.add_space(4.0);
            let mut buttons = Vec::new();
            let mut summary = format!("{ready} to rename, {unchanged} already fine");
            if conflicts > 0 {
                summary += &format!(", {conflicts} skipped because the name is taken");
            }
            ui.label(RichText::new(summary).color(if conflicts > 0 { WARN } else { MUTED }));
            ui.horizontal(|ui| {
                let button = ui.add_enabled(!self.undo.is_empty(), Button::new("Undo last rename"));
                undo = button.clicked();
                buttons.push(button);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let label = format!("Rename {ready} {}", plural(ready, "game"));
                    let enabled = ready > 0 && self.scan.is_none();
                    let button = ui.add_enabled(enabled, primary(&label));
                    apply = button.clicked();
                    buttons.push(button);
                    let button = ui.button("Close");
                    close = button.clicked();
                    buttons.insert(0, button);
                });
            });
            buttons.push(edit);
            buttons.extend(tabs);
            // The first one gets the focus: closing is the harmless choice.
            for button in &buttons {
                self.stop(ui, button, Zone::Dialog);
            }
        });
        if let Some(tab) = tab {
            self.open_tidy(tab);
        } else if apply {
            let plans = std::mem::take(&mut self.plans);
            self.apply_plans(&ctx, &plans);
        } else if undo {
            self.undo_rename(&ctx);
        }
        if close || modal.should_close() {
            self.dialog = Dialog::None;
        }
    }

    fn draw_settings_dialog(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let mut close = false;
        let modal = dialog("settings-dialog").show(&ctx, |ui| {
            ui.set_width(460.0);
            ui.heading("Settings");
            ui.add_space(4.0);
            // The heading and the button below stay in place in a small window.
            let height = ui.ctx().content_rect().height() - 190.0;
            ScrollArea::vertical().max_height(height).show(ui, |ui| {
                ui.set_width(446.0);

                for console in Console::ALL {
                    self.draw_emulator(ui, console);
                    ui.add_space(8.0);
                }

                caption(ui, "TITLE LANGUAGE");
                let before = self.config.language;
                let combo = egui::ComboBox::from_id_salt("language")
                    .selected_text(before.label())
                    .width(200.0)
                    .show_ui(ui, |ui| {
                        for language in Language::ALL {
                            ui.selectable_value(
                                &mut self.config.language,
                                language,
                                language.label(),
                            );
                        }
                    });
                // Focusable on its own, because the list is awkward with a controller.
                let rect = combo.response.rect;
                let id = Id::unique(LANGUAGE_BOX);
                if self.pad.active {
                    let language = ui.interact(rect, id, Sense::click());
                    self.stop(ui, &language, Zone::Dialog);
                }
                if self.config.language != before {
                    self.rearrange();
                }
                ui.add_space(8.0);

                caption(ui, "LIBRARY");
                let toggle = ui.checkbox(
                    &mut self.config.show_homebrew,
                    "Show homebrew and flash card tools",
                );
                self.stop(ui, &toggle, Zone::Dialog);
                if toggle.changed() {
                    self.rescan(&ctx);
                }
                ui.add_space(8.0);

                self.draw_cloud_settings(ui);
                ui.add_space(8.0);

                caption(ui, "COVERS");
                let toggle = ui.checkbox(
                    &mut self.config.download_covers,
                    "Download covers from GameTDB",
                );
                self.stop(ui, &toggle, Zone::Dialog);
                if toggle.changed() && self.config.download_covers {
                    self.covers.retain(|_, c| !matches!(c, CoverState::Missing));
                }
                if toggle.changed() {
                    self.prepare_covers();
                }
                ui.label(
                    RichText::new(
                        "Only the four letter game code is sent. There are no covers for GBA games.",
                    )
                    .color(MUTED)
                    .small(),
                );
                ui.add_space(8.0);

                caption(ui, "SOUNDS");
                ui.horizontal(|ui| {
                    let toggle = ui.checkbox(&mut self.config.sounds, "Play sounds");
                    self.stop(ui, &toggle, Zone::Dialog);
                    let slider = egui::Slider::new(&mut self.config.volume, 0.0..=1.0)
                        .show_value(false)
                        .trailing_fill(true);
                    let slider = ui.add_enabled(self.config.sounds, slider);
                    let volume = Id::unique(VOLUME_SLIDER);
                    if self.pad.active && self.config.sounds {
                        let area = ui.interact(slider.rect, volume, Sense::click());
                        self.stop(ui, &area, Zone::Dialog);
                    }
                    if slider.drag_stopped() {
                        // Lets the new volume be heard.
                        self.cue(Sound::Click);
                    }
                });
                ui.add_space(8.0);

                caption(ui, "CONTROLLER");
                let swap = &mut self.config.swap_buttons;
                let swap = ui.checkbox(swap, "Swap the confirm and back buttons");
                self.stop(ui, &swap, Zone::Dialog);
                ui.add_space(8.0);

                self.draw_updates(ui);
            });
            ui.add_space(8.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let done = ui.add(primary("Done"));
                self.stop(ui, &done, Zone::Dialog);
                close = done.clicked();
            });
        });
        if close || modal.should_close() {
            self.dialog = Dialog::None;
        }
    }

    fn draw_updates(&mut self, ui: &mut Ui) {
        caption(ui, &format!("CONCHIGLIA {}", Version::current()));
        if !self.updater.is_possible() {
            let text = "This copy was not installed, so it does not update itself.";
            ui.label(RichText::new(text).color(MUTED).small());
            return;
        }
        let toggle = ui.checkbox(&mut self.config.updates, "Update automatically");
        self.stop(ui, &toggle, Zone::Dialog);
        if toggle.changed() && self.config.updates {
            self.updater.start();
        }
        let state = self.updater.state();
        let color = if matches!(state, State::Failed(_)) {
            WARN
        } else {
            MUTED
        };
        let text = match &state {
            State::Unknown => "New versions come from GitHub.".to_owned(),
            State::Looking => "Looking for a new version…".into(),
            State::Latest => "This is the latest version.".into(),
            State::Downloading(version, part) => {
                format!("Downloading version {version}: {:.0}%", part * 100.0)
            }
            State::Ready(ready) => format!("Version {} is ready.", ready.version),
            State::Manual(version) => {
                format!("Version {version} is out. This copy cannot replace itself.")
            }
            State::Failed(problem) => format!("Could not update: {problem}"),
        };
        ui.add(Label::new(RichText::new(text).color(color).small()).wrap());
        let is_idle = self.cloud.is_none() && self.session.is_none();
        let (name, is_enabled) = match state {
            State::Looking | State::Downloading(..) => ("Look for a new version", false),
            State::Ready(_) => ("Update and restart", is_idle),
            State::Manual(_) => ("Download", true),
            _ => ("Look for a new version", true),
        };
        let button = ui.add_enabled(is_enabled, Button::new(name));
        if is_enabled {
            self.stop(ui, &button, Zone::Dialog);
        }
        if button.clicked() {
            match self.new_version() {
                Some(_) => self.update(&ui.ctx().clone()),
                None => self.updater.start(),
            }
        }
    }

    /// The program that starts the games of a console.
    fn draw_emulator(&mut self, ui: &mut Ui, console: Console) {
        caption(ui, &format!("EMULATOR FOR {} GAMES", console.name()));
        let chosen = self.config.place(console).emulator.clone();
        let text = match (&chosen, emulator::detect(console)) {
            (Some(path), _) => path.display().to_string(),
            (None, Some(path)) => format!("{} (detected)", path.display()),
            (None, None) => match console {
                Console::Ds => "None found. Choose melonDS, DeSmuME or similar.".into(),
                Console::Gba => "None found. Choose mGBA, VisualBoyAdvance-M or similar.".into(),
            },
        };
        ui.add(Label::new(text).truncate());
        ui.push_id(console.name(), |ui| {
            ui.horizontal(|ui| {
                let choose = ui.button("Choose");
                self.stop(ui, &choose, Zone::Dialog);
                if choose.clicked()
                    && let Some(path) = rfd::FileDialog::new().pick_file()
                {
                    self.config.place_mut(console).emulator = Some(path);
                }
                if chosen.is_some() {
                    let detect = ui.button("Detect automatically");
                    self.stop(ui, &detect, Zone::Dialog);
                    if detect.clicked() {
                        self.config.place_mut(console).emulator = None;
                    }
                }
            });
        });
    }

    fn draw_cloud_settings(&mut self, ui: &mut Ui) {
        caption(ui, "CLOUD SAVES");
        if !self.config.cloud.is_complete() {
            let text = "Share saves with your other devices through a Conchiglia Cloud server.";
            ui.label(RichText::new(text).color(MUTED).small());
            let connect = ui.button("Connect");
            self.stop(ui, &connect, Zone::Dialog);
            if connect.clicked() {
                self.open_connect();
            }
            return;
        }
        let text = format!("Share saves as {}", self.config.cloud.user);
        let toggle = ui.checkbox(&mut self.config.cloud.enabled, text);
        self.stop(ui, &toggle, Zone::Dialog);
        if toggle.changed() {
            self.sync_saves(Tell::Always);
        }
        ui.horizontal(|ui| {
            ui.label(RichText::new("Server").color(MUTED));
            let width = ui.available_width() - 160.0;
            let field = TextEdit::singleline(&mut self.config.cloud.server);
            ui.add(field.desired_width(width).margin(vec2(10.0, 7.0)));
            let again = ui.button("Connect again");
            self.stop(ui, &again, Zone::Dialog);
            if again.clicked() {
                self.open_connect();
            }
        });
        let text = "GBA games are read whole to find their saves, each only the first time.";
        ui.label(RichText::new(text).color(MUTED).small());
        if let Some((message, good)) = &self.cloud_status
            && self.cloud.is_none()
        {
            let color = if *good { MUTED } else { WARN };
            let message = sentence(message);
            ui.add(Label::new(RichText::new(message).color(color).small()).wrap());
        }
    }

    fn draw_shortcuts_dialog(&mut self, ui: &mut Ui) {
        let command = tools::COMMAND;
        let mut close = false;
        let modal = dialog("shortcuts-dialog").show(&ui.ctx().clone(), |ui| {
            ui.set_width(380.0);
            ui.heading("Keyboard shortcuts");
            ui.label(
                RichText::new(concat!("Conchiglia ", env!("CARGO_PKG_VERSION")))
                    .color(MUTED)
                    .small(),
            );
            ui.add_space(4.0);
            for (keys, action) in [
                ("Arrows".to_owned(), "Move around"),
                ("Enter".to_owned(), "Play"),
                ("Space".to_owned(), "Show or hide details"),
                ("1, 2, 3".to_owned(), "Change the order"),
                (format!("{command} D, {command} G"), "DS or GBA games"),
                (format!("{command} F"), "Search"),
                (format!("{command} O"), "Open a folder"),
                (format!("{command} R"), "Refresh"),
                (format!("{command} T"), "Tidy up file names"),
                (format!("{command} ,"), "Settings"),
                (format!("{command} Q"), "Quit"),
            ] {
                ui.horizontal(|ui| {
                    ui.set_height(20.0);
                    ui.label(action);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(RichText::new(keys).font(theme::bold(13.0)).color(MUTED));
                    });
                });
            }
            ui.add_space(8.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let done = ui.add(primary("Done"));
                self.stop(ui, &done, Zone::Dialog);
                close = done.clicked();
            });
        });
        if close || modal.should_close() {
            self.dialog = Dialog::None;
        }
    }

    fn draw_toast(&mut self, ui: &Ui, screen: Rect) {
        const VISIBLE: f32 = 3.5;
        let Some(toast) = &self.toast else {
            return;
        };
        let age = toast.since.elapsed().as_secs_f32();
        if age > VISIBLE {
            self.toast = None;
            return;
        }
        let opacity = (age / 0.15).min((VISIBLE - age) / 0.3).clamp(0.0, 1.0);
        let next = if opacity < 1.0 {
            0.0
        } else {
            VISIBLE - 0.3 - age
        };
        ui.ctx()
            .request_repaint_after(Duration::from_secs_f32(next.max(0.0)));

        let layer = egui::LayerId::new(egui::Order::Tooltip, Id::unique("toast"));
        let mut painter = ui.ctx().layer_painter(layer);
        painter.set_opacity(opacity);
        let ink = Color32::WHITE;
        let width = screen.width() * 0.6;
        let galley = painter.layout(toast.text.clone(), theme::bold(14.0), ink, width);
        let center = pos2(
            screen.center().x,
            screen.max.y - tools::FOOTER - 20.0 - galley.size().y / 2.0,
        );
        let rect = Rect::from_center_size(center, galley.size() + vec2(58.0, 20.0));
        painter.rect_filled(rect, 18.0, TEXT);
        let color = if toast.is_error {
            Color32::from_rgb(255, 122, 108)
        } else {
            Color32::from_rgb(96, 214, 138)
        };
        painter.circle_filled(rect.left_center() + vec2(20.0, 0.0), 5.0, color);
        let at = pos2(rect.min.x + 34.0, center.y - galley.size().y / 2.0);
        painter.galley(at, galley, ink);
    }
}

/// Runs `add` in a child area without affecting the surrounding layout.
pub(super) fn region(ui: &mut Ui, rect: Rect, layout: Layout, add: impl FnOnce(&mut Ui)) {
    let mut child = ui.new_child(UiBuilder::new().max_rect(rect).layout(layout));
    child.set_clip_rect(rect.expand(2.0).intersect(ui.clip_rect()));
    add(&mut child);
}

pub(super) fn dialog(id: &str) -> egui::Modal {
    egui::Modal::new(Id::unique(id)).backdrop_color(VEIL).frame(
        egui::Frame::new()
            .fill(Color32::WHITE)
            .shadow(egui::Shadow {
                offset: [0, 10],
                blur: 40,
                spread: 0,
                color: Color32::from_black_alpha(70),
            })
            .corner_radius(CARD_RADIUS)
            .inner_margin(24.0),
    )
}

fn draw_plan(ui: &mut Ui, plan: &rename::Plan) {
    let name = |p: &Path| {
        p.file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    };
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 40.0), Sense::hover());
    let conflict = plan.status == Status::Conflict;
    region(ui, rect, Layout::top_down(Align::Min), |ui| {
        ui.spacing_mut().item_spacing.y = 1.0;
        ui.add(Label::new(RichText::new(name(&plan.from)).color(MUTED).small()).truncate());
        let color = if conflict { WARN } else { TEXT };
        ui.add(Label::new(RichText::new(name(&plan.to)).color(color)).truncate());
    });
}

pub(super) fn primary(text: &str) -> Button<'static> {
    Button::new(
        RichText::new(text)
            .font(theme::bold(15.0))
            .color(Color32::WHITE),
    )
    .fill(ACCENT)
}

/// One of a few things to choose from.
pub(super) fn option(text: &str, is_chosen: bool) -> Button<'static> {
    if is_chosen {
        primary(text)
    } else {
        Button::new(RichText::new(text).font(theme::bold(15.0)))
    }
}

pub(super) fn caption(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).font(theme::bold(11.5)).color(MUTED));
}

fn badge(ui: &Ui, tile: Rect, text: &str, color: Color32) {
    let painter = ui.painter();
    let ink = Color32::WHITE;
    let galley = painter.layout_no_wrap(text.to_owned(), theme::bold(10.5), ink);
    let size = galley.size() + vec2(14.0, 7.0);
    let rect = Rect::from_min_size(tile.min + Vec2::splat(10.0), size);
    painter.rect_filled(rect, rect.height() / 2.0, color);
    painter.galley(rect.center() - galley.size() / 2.0, galley, ink);
}

pub(super) fn pressed_amount(ui: &Ui, response: &egui::Response) -> f32 {
    let down = response.is_pointer_button_down_on();
    ui.ctx()
        .animate_bool_with_time(response.id.with("press"), down, 0.07)
}

pub(super) fn ago(now: u64, then: u64) -> String {
    let seconds = now.saturating_sub(then);
    let (count, unit) = match seconds {
        0..60 => return "Just now".into(),
        60..3600 => (seconds / 60, "minute"),
        3600..86_400 => (seconds / 3600, "hour"),
        86_400..2_592_000 => (seconds / 86_400, "day"),
        2_592_000..31_536_000 => (seconds / 2_592_000, "month"),
        _ => (seconds / 31_536_000, "year"),
    };
    format!("{count} {} ago", plural(count as usize, unit))
}

fn duration(seconds: u64) -> String {
    match seconds {
        0..60 => format!("{seconds}s"),
        60..3600 => format!("{}m", seconds / 60),
        _ => format!("{}h {}m", seconds / 3600, seconds % 3600 / 60),
    }
}

pub(super) fn bytes(size: u64) -> String {
    const MIB: u64 = 1024 * 1024;
    if size >= MIB {
        format!("{:.0} MB", size as f64 / MIB as f64)
    } else {
        format!("{} KB", size.div_ceil(1024))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_for_humans() {
        assert_eq!(ago(100, 90), "Just now");
        assert_eq!(ago(90_000, 0), "1 day ago");
        assert_eq!(ago(0, 50), "Just now");
        assert_eq!(duration(3_725), "1h 2m");
        assert_eq!(bytes(64 * 1024 * 1024), "64 MB");
        assert_eq!(bytes(512), "1 KB");
    }
}
