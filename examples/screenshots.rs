//! Drives the real app with scripted input and saves a PNG of each screen:
//! `cargo run --example screenshots -- games/folder output/folder`
//! Add `--window-menu` to see the menu bar of Windows and Linux on macOS.

use std::path::PathBuf;
use std::time::Instant;

use conchiglia::gamepad::{Pad, Style};
use eframe::egui::{self, Event, Key, Modifiers, PointerButton, Pos2, pos2};

enum Step {
    Wait(f32),
    Press(Key),
    /// With the key of the shortcuts.
    Command(Key),
    Pad(Pad),
    Click(Pos2),
    Type(&'static str),
    /// In the middle of the window.
    Scroll(f32),
    /// This version of the program is out.
    Update(&'static str),
    Shot(&'static str),
}

struct Driver {
    app: conchiglia::ui::App,
    output: PathBuf,
    steps: std::vec::IntoIter<Step>,
    resume: Instant,
    events: Vec<Vec<Event>>,
}

impl Driver {
    fn press(&mut self, key: Key, modifiers: Modifiers) {
        let event = |pressed| Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers,
        };
        self.events = vec![vec![event(true)], vec![event(false)]];
    }
}

impl eframe::App for Driver {
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        // Ignore the real mouse and keyboard so the result is repeatable.
        raw.events.clear();
        if !self.events.is_empty() {
            raw.events = self.events.remove(0);
        }
        self.app.raw_input_hook(ctx, raw);
    }

    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.app.logic(ctx, frame);
        ctx.request_repaint();
        if Instant::now() < self.resume || !self.events.is_empty() {
            return;
        }
        match self.steps.next() {
            None => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            Some(Step::Wait(seconds)) => {
                self.resume = Instant::now() + std::time::Duration::from_secs_f32(seconds);
            }
            Some(Step::Update(version)) => self.app.simulate_update(version),
            Some(Step::Pad(pad)) => self.app.simulate_pad(pad, Style::Xbox),
            Some(Step::Press(key)) => self.press(key, Modifiers::NONE),
            Some(Step::Command(key)) => self.press(key, Modifiers::COMMAND),
            Some(Step::Click(pos)) => {
                let event = |pressed| Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                };
                self.events = vec![
                    vec![Event::PointerMoved(pos)],
                    vec![event(true)],
                    vec![event(false)],
                    vec![Event::PointerGone],
                ];
            }
            Some(Step::Scroll(distance)) => {
                let wheel = Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0.0, distance),
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Wheel,
                    modifiers: Modifiers::NONE,
                };
                let middle = ctx.content_rect().center();
                self.events = vec![vec![Event::PointerMoved(middle)], vec![wheel]];
            }
            Some(Step::Type(text)) => self.events = vec![vec![Event::Text(text.into())]],
            Some(Step::Shot(name)) => {
                let path = self.output.join(format!("{name}.png"));
                ctx.request_screenshot(move |shot| {
                    let [w, h] = shot.resolution();
                    let pixels = shot.pixels().iter().flat_map(|p| p.to_array()).collect();
                    let image = image::RgbaImage::from_raw(w as u32, h as u32, pixels).unwrap();
                    image.save(&path).unwrap();
                    println!("{}", path.display());
                });
            }
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.app.ui(ui, frame);
    }

    fn on_exit(&mut self, gl: Option<&eframe::glow::Context>) {
        self.app.on_exit(gl);
    }
}

fn main() -> eframe::Result {
    let mut args = std::env::args_os().skip(1).map(PathBuf::from);
    let (games, output) = (args.next().expect("games"), args.next().expect("output"));
    let window_menu = args
        .next()
        .is_some_and(|a| a.as_os_str() == "--window-menu");
    std::fs::create_dir_all(&output).expect("output folder");
    // The cloud, above the games.
    let has_menu = window_menu || cfg!(not(target_os = "macos"));
    let cloud = pos2(201.0, if has_menu { 66.0 } else { 36.0 });
    use Step::{Click, Command, Press, Shot, Type, Wait};
    let steps = vec![
        Wait(4.0),
        Press(Key::ArrowRight),
        Press(Key::ArrowDown),
        Wait(0.8),
        Shot("1-grid"),
        Press(Key::Space),
        Wait(0.8),
        Shot("2-details"),
        Press(Key::Escape),
        Press(Key::Num2),
        Wait(0.8),
        Shot("3-recent"),
        Command(Key::T),
        Wait(0.6),
        Shot("4-rename"),
        Step::Pad(Pad::R1),
        Wait(2.0),
        Shot("4-saves"),
        Step::Pad(Pad::R1),
        Wait(0.6),
        Shot("4-duplicates"),
        Press(Key::Escape),
        Command(Key::Comma),
        Wait(0.6),
        Shot("5-settings"),
        Press(Key::Escape),
        Command(Key::F),
        Type("poke"),
        Wait(0.6),
        Shot("6-search"),
        Click(pos2(30.0, 16.0)),
        Wait(0.6),
        Shot("7-menu"),
        Press(Key::Escape),
        Press(Key::Escape),
        // The games of the other console, if their folder was chosen before.
        Command(Key::G),
        Wait(1.5),
        Shot("8-gba"),
        Click(cloud),
        Wait(0.6),
        Shot("9-connect"),
        Press(Key::Escape),
        Step::Update("9.9.9"),
        Wait(0.6),
        Shot("10-update"),
        Command(Key::Comma),
        Wait(0.6),
        Step::Scroll(-2000.0),
        Wait(1.0),
        Shot("10-update-settings"),
        Wait(0.3),
    ];
    eframe::run_native(
        "Conchiglia",
        conchiglia::ui::native_options(),
        Box::new(|cc| {
            let mut app = conchiglia::ui::App::new(&cc.egui_ctx, Some(games));
            if window_menu {
                app.use_window_menu();
            }
            Ok(Box::new(Driver {
                app,
                output,
                steps: steps.into_iter(),
                resume: Instant::now(),
                events: Vec::new(),
            }))
        }),
    )
}
