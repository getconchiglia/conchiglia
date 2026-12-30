//! The window that connects the program to a server, with the code that the web page of the
//! server shows: seen by the webcam, in a picture, or as text.

use std::path::Path;

use egui::{
    Align, Align2, Button, Color32, ColorImage, FontId, Label, Layout, Rect, RichText, Sense,
    TextEdit, TextureHandle, TextureOptions, Ui, Vec2, pos2, vec2,
};
use image::GrayImage;

use super::pad::Zone;
use super::theme::{self, MUTED, TEXT, WARN};
use super::views::{dialog, primary, region};
use super::{App, Dialog};
use crate::camera::{Camera, Problem};
use crate::cloud::{Account, Tell};
use crate::qr::{self, Found};

const WIDTH: f32 = 480.0;
const VIEW: f32 = 270.0;

/// What there is while the window is open.
#[derive(Default)]
pub struct Connect {
    /// Turned on by the user.
    camera: Option<Camera>,
    /// What it sees.
    view: Option<TextureHandle>,
    problem: Option<Problem>,
    /// The code, typed or pasted.
    text: String,
    /// Why what was given does not work.
    mistake: Option<&'static str>,
}

const NOT_OURS: &str = "This QR code is not from Conchiglia Cloud.";

impl App {
    pub(super) fn open_connect(&mut self) {
        self.connect = Some(Connect::default());
        self.dialog = Dialog::Connect;
    }

    fn turn_webcam_on(&mut self) {
        let ctx = self.context.clone();
        if let Some(connect) = &mut self.connect {
            connect.problem = None;
            connect.mistake = None;
            connect.camera = Some(Camera::open(move || ctx.request_repaint()));
        }
    }

    /// Looks for the code in a picture that was chosen, or dropped on the window.
    pub(super) fn read_code_in(&mut self, path: &Path) {
        let picture = image::open(path).map(|p| p.into_luma8());
        match picture {
            Ok(picture) => self.read_code(&picture),
            Err(error) => {
                log::debug!("not a picture: {error}");
                self.fail("This file is not a PNG or JPEG picture.");
            }
        }
    }

    fn read_code(&mut self, picture: &GrayImage) {
        match qr::find_in_file(picture) {
            Found::Account(account) => self.connect_to(account),
            Found::Other => self.fail(NOT_OURS),
            Found::Nothing => self.fail("There is no QR code that can be read in this picture."),
        }
    }

    fn fail(&mut self, mistake: &'static str) {
        if let Some(connect) = &mut self.connect {
            connect.mistake = Some(mistake);
        }
    }

    fn connect_to(&mut self, account: Account) {
        log::info!("connecting to {} as {}", account.server, account.user);
        self.config.cloud = account;
        self.cloud_status = None;
        // This also turns the webcam off.
        self.connect = None;
        self.dialog = Dialog::None;
        self.info(format!("Connected as {}", self.config.cloud.user));
        self.sync_saves(Tell::Always);
    }

    /// Takes what the webcam and the clipboard have.
    fn receive_code(&mut self, ctx: &egui::Context) {
        let pasted = ctx.input(|i| {
            i.events.iter().rev().find_map(|event| match event {
                egui::Event::PasteImage(picture) => Some(picture.clone()),
                _ => None,
            })
        });
        if let Some(picture) = pasted {
            self.read_code(&to_gray(&picture));
        }
        let Some(connect) = &mut self.connect else {
            return;
        };
        let Some(camera) = &connect.camera else {
            return;
        };
        if let Some(picture) = camera.picture() {
            let size = [picture.width() as usize, picture.height() as usize];
            let picture = ColorImage::from_rgba_unmultiplied(size, picture.as_raw());
            match &mut connect.view {
                Some(view) => view.set(picture, TextureOptions::LINEAR),
                None => {
                    let view = ctx.load_texture("webcam", picture, TextureOptions::LINEAR);
                    connect.view = Some(view);
                }
            }
        }
        if let Some(problem) = camera.problem() {
            connect.problem = Some(problem);
            connect.camera = None;
            connect.view = None;
            return;
        }
        match camera.found() {
            Some(Found::Account(account)) => self.connect_to(account),
            Some(Found::Other) => connect.mistake = Some(NOT_OURS),
            Some(Found::Nothing) | None => {}
        }
    }

    pub(super) fn draw_connect_dialog(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        self.receive_code(&ctx);
        if self.connect.is_none() {
            return;
        }
        let (mut close, mut turn_on, mut choose) = (false, false, false);
        let mut account = None;
        let modal = dialog("connect-dialog").show(&ctx, |ui| {
            ui.set_width(WIDTH);
            ui.heading("Connect to the cloud");
            let text = "On the web page of your Conchiglia Cloud server, add this computer. \
                        Then show its QR code to the webcam, or paste the code or a picture of it.";
            ui.add(Label::new(RichText::new(text).color(MUTED)).wrap());
            ui.add_space(4.0);
            let Some(connect) = &mut self.connect else {
                return;
            };
            let (view, _) = ui.allocate_exact_size(vec2(WIDTH, VIEW), Sense::hover());
            connect.draw_view(ui, view);
            let mut stops = Vec::new();
            if connect.camera.is_none() {
                let again = connect.problem.is_some();
                let label = if again {
                    "Try again"
                } else {
                    "Turn the webcam on"
                };
                let size = vec2(190.0, 36.0);
                let center = view.center() + vec2(0.0, if again { 48.0 } else { 34.0 });
                let place = Rect::from_center_size(center, size);
                region(ui, place, Layout::top_down(Align::Center), |ui| {
                    let button = ui.add(primary(label).min_size(size));
                    turn_on = button.clicked();
                    stops.push(button);
                });
            }
            ui.add_space(4.0);
            let field = TextEdit::singleline(&mut connect.text)
                .hint_text("Connection code, as text")
                .desired_width(f32::INFINITY)
                .margin(vec2(12.0, 8.0));
            if ui.add(field).changed() {
                account = Account::from_code(&connect.text);
                let is_wrong = account.is_none() && !connect.text.trim().is_empty();
                connect.mistake = is_wrong
                    .then_some("This is not a whole connection code. It begins with conchiglia:");
            }
            if let Some(mistake) = connect.mistake {
                ui.add(Label::new(RichText::new(mistake).color(WARN)).wrap());
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let button = ui.add(Button::new("Choose a picture"));
                choose = button.clicked();
                stops.push(button);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let cancel = ui.button("Cancel");
                    close = cancel.clicked();
                    stops.push(cancel);
                });
            });
            for stop in &stops {
                self.stop(ui, stop, Zone::Dialog);
            }
        });
        if let Some(account) = account {
            self.connect_to(account);
        } else if turn_on {
            self.turn_webcam_on();
        } else if choose {
            let picture = rfd::FileDialog::new()
                .set_title("Choose a picture of the QR code")
                .add_filter("Pictures", &["png", "jpg", "jpeg"])
                .pick_file();
            if let Some(path) = picture {
                self.read_code_in(&path);
            }
        } else if close || modal.should_close() {
            self.dialog = Dialog::None;
        }
    }
}

impl Connect {
    /// What the webcam sees, or why it does not.
    fn draw_view(&self, ui: &Ui, rect: Rect) {
        let painter = ui.painter().with_clip_rect(rect);
        let write = |text: &str, y: f32, font: FontId, color| {
            let galley = painter.layout(text.to_owned(), font, color, rect.width() - 60.0);
            let at = Align2::CENTER_CENTER.anchor_size(pos2(rect.center().x, y), galley.size());
            painter.galley(at.min, galley, color);
        };
        let small = FontId::proportional(13.5);
        let middle = rect.center().y;
        if let Some(view) = &self.view {
            painter.rect_filled(rect, 16.0, TEXT);
            // As much as fits, and as in a mirror, so that it is easy to aim.
            let seen = view.resolution_vec2();
            let scale = (rect.width() / seen.x).max(rect.height() / seen.y);
            let part = rect.size() / (seen * scale);
            let (left, top) = ((1.0 - part.x) / 2.0, (1.0 - part.y) / 2.0);
            let uv = Rect::from_min_max(pos2(1.0 - left, top), pos2(left, 1.0 - top));
            let picture = egui::epaint::RectShape::filled(rect, 16.0, Color32::WHITE);
            painter.add(picture.with_texture(view.id(), uv));
            let sights = Rect::from_center_size(rect.center(), Vec2::splat(rect.height() * 0.72));
            theme::sights(&painter, sights, Color32::WHITE);
            return;
        }
        painter.rect_filled(rect, 16.0, theme::WELL);
        if self.camera.is_some() {
            write("Turning the webcam on…", middle, theme::bold(15.0), TEXT);
            let text = "The system may ask whether Conchiglia may use it.";
            write(text, middle + 24.0, small, MUTED);
            return;
        }
        let sights = Rect::from_center_size(rect.center(), Vec2::splat(rect.height() * 0.8));
        theme::sights(&painter, sights, Color32::from_rgb(196, 200, 212));
        match &self.problem {
            Some(problem) => write(&problem.text(), middle - 14.0, small, WARN),
            None => {
                write("Scan the QR code", middle - 26.0, theme::bold(16.0), TEXT);
                let text = "What it sees stays on this computer.";
                write(text, middle - 4.0, small, MUTED);
            }
        }
    }
}

fn to_gray(picture: &ColorImage) -> GrayImage {
    let [width, height] = picture.resolution();
    let light = |c: &Color32| {
        // What is not opaque lies on white.
        let [red, green, blue, alpha] = c.to_array().map(u32::from);
        ((red * 5 + green * 9 + blue * 2) / 16 + 255 - alpha).min(255) as u8
    };
    let pixels = picture.pixels().iter().map(light).collect();
    GrayImage::from_raw(width as u32, height as u32, pixels).unwrap_or_default()
}

/// Whatever way the window closes, the webcam goes off with it.
pub fn close_unused(connect: &mut Option<Connect>, dialog: Dialog) {
    if dialog != Dialog::Connect {
        *connect = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pasted_pictures_are_as_light_as_they_look() {
        let colors = [Color32::WHITE, Color32::BLACK, Color32::TRANSPARENT];
        let gray = to_gray(&ColorImage::new([3, 1], colors.to_vec()));
        assert_eq!(gray.as_raw(), &[255, 0, 255]);
    }

    #[test]
    fn nothing_is_kept_when_the_window_closes() {
        let mut connect = Some(Connect::default());
        close_unused(&mut connect, Dialog::Connect);
        assert!(connect.is_some());
        close_unused(&mut connect, Dialog::None);
        assert!(connect.is_none());
    }
}
