//! The menu bar. One description of the menus drives the native bar on macOS,
//! the bar drawn inside the window elsewhere, and the keyboard shortcuts.

use std::path::PathBuf;

use egui::{Button, Key, KeyboardShortcut, Modifiers, Ui, ViewportCommand};

use super::{App, Dialog};
use crate::cloud::Tell;
use crate::library::SortMode;
use crate::nds::Console;
use crate::sound::Sound;

#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    OpenFolder,
    OpenRecent(PathBuf),
    ClearRecent,
    Refresh,
    Reveal,
    Settings,
    Quit,
    Cut,
    Copy,
    Paste,
    Find,
    TidyNames,
    LostSaves,
    Duplicates,
    UndoRename,
    Show(Console),
    Sort(SortMode),
    ToggleDetails,
    ToggleFullscreen,
    ToggleSounds,
    ToggleHomebrew,
    Play,
    SyncGame,
    SyncSaves,
    ChooseCover,
    Shortcuts,
}

/// Standard macOS entries that the system itself implements.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum System {
    About,
    Services,
    Hide,
    HideOthers,
    ShowAll,
    Minimize,
    Zoom,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub label: String,
    pub command: Command,
    pub shortcut: Option<KeyboardShortcut>,
    pub enabled: bool,
    /// `Some` for entries that show a check mark.
    pub checked: Option<bool>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Entry {
    Item(Item),
    Submenu(String, Vec<Entry>),
    System(System),
    Separator,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Menu {
    pub title: &'static str,
    pub entries: Vec<Entry>,
}

fn item(label: impl Into<String>, command: Command) -> Item {
    Item {
        label: label.into(),
        command,
        shortcut: None,
        enabled: true,
        checked: None,
    }
}

impl Item {
    fn key(mut self, key: Key) -> Self {
        self.shortcut = Some(KeyboardShortcut::new(Modifiers::COMMAND, key));
        self
    }

    fn when(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    fn checked(mut self, checked: bool) -> Self {
        self.checked = Some(checked);
        self
    }
}

impl From<Item> for Entry {
    fn from(item: Item) -> Self {
        Self::Item(item)
    }
}

fn reveal_label() -> &'static str {
    if cfg!(target_os = "macos") {
        "Show in Finder"
    } else if cfg!(windows) {
        "Show in Explorer"
    } else {
        "Show in file manager"
    }
}

impl App {
    fn menus(&self) -> Vec<Menu> {
        // An open dialog has to be dealt with first.
        let free = self.dialog == Dialog::None;
        let game = free && self.selected.is_some();
        let native = !self.window_menu;

        let mut recent: Vec<Entry> = self
            .place()
            .recent
            .iter()
            .map(|p| item(p.display().to_string(), Command::OpenRecent(p.clone())).into())
            .collect();
        recent.push(Entry::Separator);
        recent.push(
            item("Clear list", Command::ClearRecent)
                .when(!self.place().recent.is_empty())
                .into(),
        );
        let settings = item("Settings…", Command::Settings)
            .key(Key::Comma)
            .when(free);
        let quit = item("Quit Conchiglia", Command::Quit).key(Key::Q);

        let mut menus = Vec::new();
        if native {
            menus.push(Menu {
                title: "Conchiglia",
                entries: vec![
                    Entry::System(System::About),
                    Entry::Separator,
                    settings.clone().into(),
                    Entry::Separator,
                    Entry::System(System::Services),
                    Entry::Separator,
                    Entry::System(System::Hide),
                    Entry::System(System::HideOthers),
                    Entry::System(System::ShowAll),
                    Entry::Separator,
                    quit.clone().into(),
                ],
            });
        }

        let mut file = vec![
            item("Open folder…", Command::OpenFolder)
                .key(Key::O)
                .when(free)
                .into(),
            Entry::Submenu("Open recent".into(), recent),
            item("Refresh", Command::Refresh)
                .key(Key::R)
                .when(free && self.root.is_some())
                .into(),
            Entry::Separator,
            item(reveal_label(), Command::Reveal).when(game).into(),
        ];
        if !native {
            file.extend([
                Entry::Separator,
                settings.into(),
                Entry::Separator,
                quit.into(),
            ]);
        }
        menus.push(Menu {
            title: "File",
            entries: file,
        });

        let mut edit = Vec::new();
        if native {
            // Clicking a menu inside the window would take the focus away from
            // the text field, so these only make sense in a native menu.
            edit.extend([
                item("Cut", Command::Cut).key(Key::X).into(),
                item("Copy", Command::Copy).key(Key::C).into(),
                item("Paste", Command::Paste).key(Key::V).into(),
                Entry::Separator,
            ]);
        }
        edit.extend([
            item("Find", Command::Find).key(Key::F).when(free).into(),
            Entry::Separator,
            item("Tidy up file names…", Command::TidyNames)
                .key(Key::T)
                .when(free && !self.games.is_empty() && !self.is_gba())
                .into(),
            item("Assign lost saves…", Command::LostSaves)
                .when(free && !self.games.is_empty())
                .into(),
            item("Remove duplicates…", Command::Duplicates)
                .when(free && !self.games.is_empty())
                .into(),
            item("Undo last rename", Command::UndoRename)
                .when(free && !self.undo.is_empty())
                .into(),
        ]);
        menus.push(Menu {
            title: "Edit",
            entries: edit,
        });

        let sort = |label, mode, key| {
            item(label, Command::Sort(mode))
                .key(key)
                .when(free)
                .checked(self.config.sort == mode)
                .into()
        };
        let show = |console: Console, key| {
            item(format!("{} games", console.name()), Command::Show(console))
                .key(key)
                .when(free)
                .checked(self.config.console == console)
                .into()
        };
        menus.push(Menu {
            title: "View",
            entries: vec![
                show(Console::Ds, Key::D),
                show(Console::Gba, Key::G),
                Entry::Separator,
                sort("Sort by title", SortMode::Title, Key::Num1),
                sort("Sort by last played", SortMode::Recent, Key::Num2),
                sort("Sort by most played", SortMode::MostPlayed, Key::Num3),
                Entry::Separator,
                item("Details", Command::ToggleDetails)
                    .key(Key::I)
                    .when(game)
                    .checked(self.details_open)
                    .into(),
                item("Homebrew", Command::ToggleHomebrew)
                    .when(free)
                    .checked(self.config.show_homebrew)
                    .into(),
                item("Full screen", Command::ToggleFullscreen).into(),
                Entry::Separator,
                item("Sounds", Command::ToggleSounds)
                    .checked(self.config.sounds)
                    .into(),
            ],
        });
        let is_idle = self.cloud.is_none() && self.session.is_none();
        let may_sync = is_idle && self.config.cloud.is_ready();
        menus.push(Menu {
            title: "Game",
            entries: vec![
                item("Play", Command::Play)
                    .key(Key::Enter)
                    .when(game && self.session.is_none())
                    .into(),
                item("Synchronize this game", Command::SyncGame)
                    .when(game && may_sync)
                    .into(),
                item("Synchronize all saves", Command::SyncSaves)
                    .when(may_sync)
                    .into(),
                item("Choose cover…", Command::ChooseCover)
                    .when(game)
                    .into(),
            ],
        });
        if native {
            menus.push(Menu {
                title: "Window",
                entries: vec![Entry::System(System::Minimize), Entry::System(System::Zoom)],
            });
        }
        menus.push(Menu {
            title: "Help",
            entries: vec![
                item("Keyboard shortcuts", Command::Shortcuts)
                    .when(free)
                    .into(),
            ],
        });
        menus
    }

    pub(super) fn run(&mut self, ctx: &egui::Context, command: Command) {
        log::debug!("command {command:?}");
        self.cue(Sound::Click);
        match command {
            Command::OpenFolder => self.choose_folder(ctx),
            Command::OpenRecent(folder) => self.open_folder(ctx, folder),
            Command::ClearRecent => self.config.place_mut(self.config.console).recent.clear(),
            Command::Refresh => self.rescan(ctx),
            Command::Reveal => self.reveal(),
            Command::Settings => self.dialog = Dialog::Settings,
            Command::Quit => ctx.send_viewport_cmd(ViewportCommand::Close),
            Command::Cut => ctx.send_viewport_cmd(ViewportCommand::RequestCut),
            Command::Copy => ctx.send_viewport_cmd(ViewportCommand::RequestCopy),
            Command::Paste => ctx.send_viewport_cmd(ViewportCommand::RequestPaste),
            Command::Find => self.focus_search = true,
            Command::TidyNames => self.open_tidy(Dialog::Rename),
            Command::LostSaves => self.open_tidy(Dialog::Saves),
            Command::Duplicates => self.open_tidy(Dialog::Duplicates),
            Command::UndoRename => self.undo_rename(ctx),
            Command::Show(console) => self.show_console(ctx, console),
            Command::Sort(mode) => self.set_sort(mode),
            Command::ToggleDetails => self.details_open = !self.details_open,
            Command::ToggleFullscreen => {
                let fullscreen = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
                ctx.send_viewport_cmd(ViewportCommand::Fullscreen(!fullscreen));
            }
            Command::ToggleSounds => self.config.sounds = !self.config.sounds,
            Command::ToggleHomebrew => {
                self.config.show_homebrew = !self.config.show_homebrew;
                self.rescan(ctx);
            }
            Command::Play => self.play(),
            Command::SyncGame => self.sync_game(None, Tell::Always),
            Command::SyncSaves => self.sync_saves(Tell::Always),
            Command::ChooseCover => self.choose_cover(),
            Command::Shortcuts => self.dialog = Dialog::Shortcuts,
        }
        ctx.request_repaint();
    }

    pub(super) fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        let pressed = self.menus().into_iter().find_map(|menu| {
            menu.entries.into_iter().find_map(|entry| match entry {
                Entry::Item(item) if item.enabled => item
                    .shortcut
                    .is_some_and(|s| ctx.input_mut(|i| i.consume_shortcut(&s)))
                    .then_some(item.command),
                _ => None,
            })
        });
        if let Some(command) = pressed {
            self.run(ctx, command);
        }
    }

    pub(super) fn draw_window_menu(&mut self, ui: &mut Ui) {
        let mut chosen = None;
        egui::MenuBar::new().ui(ui, |ui| {
            for menu in self.menus() {
                ui.menu_button(menu.title, |ui| {
                    draw_entries(ui, menu.entries, &mut chosen);
                });
            }
        });
        if let Some(command) = chosen {
            self.run(&ui.ctx().clone(), command);
        }
    }

    #[cfg(target_os = "macos")]
    pub(super) fn sync_native_menu(&mut self, ctx: &egui::Context) {
        if self.window_menu {
            return;
        }
        let menus = self.menus();
        let native = self
            .native_menu
            .get_or_insert_with(|| native::NativeMenu::new(ctx));
        native.sync(menus);
        while let Some(command) = self.native_menu.as_ref().and_then(|m| m.next_command()) {
            self.run(ctx, command);
        }
    }
}

fn draw_entries(ui: &mut Ui, entries: Vec<Entry>, chosen: &mut Option<Command>) {
    ui.set_min_width(220.0);
    for entry in entries {
        match entry {
            Entry::Separator => drop(ui.separator()),
            Entry::System(_) => {}
            Entry::Submenu(label, entries) => {
                ui.menu_button(label, |ui| draw_entries(ui, entries, chosen));
            }
            Entry::Item(item) => {
                let mut button = Button::new(&item.label).selected(item.checked == Some(true));
                if let Some(shortcut) = &item.shortcut {
                    button = button.shortcut_text(ui.ctx().format_shortcut(shortcut));
                }
                if ui.add_enabled(item.enabled, button).clicked() {
                    *chosen = Some(item.command);
                    ui.close();
                }
            }
        }
    }
}

#[cfg(target_os = "macos")]
pub mod native {
    use std::collections::HashMap;
    use std::sync::Arc;
    use std::sync::mpsc::{Receiver, channel};

    use muda::accelerator::KeyAccelerator;
    use muda::{
        AboutMetadataBuilder, CheckMenuItem, IsMenuItem, MenuEvent, MenuId, MenuItem,
        PredefinedMenuItem, Submenu,
    };

    use super::{Command, Entry, Item, Menu, System};

    /// Keeps the macOS menu bar in step with the app's state.
    pub struct NativeMenu {
        shown: Vec<Menu>,
        bar: muda::Menu,
        commands: HashMap<MenuId, Command>,
        events: Receiver<MenuId>,
    }

    impl NativeMenu {
        pub fn new(ctx: &egui::Context) -> Self {
            let (send, events) = channel();
            let ctx = ctx.clone();
            MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
                let _ = send.send(event.id);
                ctx.request_repaint();
            })));
            Self {
                shown: Vec::new(),
                bar: muda::Menu::new(),
                commands: HashMap::new(),
                events,
            }
        }

        pub fn next_command(&self) -> Option<Command> {
            self.events
                .try_iter()
                .find_map(|id| self.commands.get(&id).cloned())
        }

        /// Rebuilds the bar, but only if something in it changed.
        pub fn sync(&mut self, menus: Vec<Menu>) {
            if self.shown == menus {
                return;
            }
            log::debug!("updating the macOS menu bar");
            // Commands of the previous bar stay valid: a click may be pending.
            let mut commands = HashMap::new();
            match build(&menus, &mut commands) {
                Ok(bar) => {
                    bar.init_for_nsapp();
                    self.bar = bar;
                    self.commands.retain(|id, _| !commands.contains_key(id));
                    if self.commands.len() > 200 {
                        self.commands.clear();
                    }
                    self.commands.extend(commands);
                }
                Err(error) => log::warn!("could not build the menu bar: {error}"),
            }
            self.shown = menus;
        }
    }

    fn build(menus: &[Menu], commands: &mut HashMap<MenuId, Command>) -> muda::Result<muda::Menu> {
        let bar = muda::Menu::new();
        for menu in menus {
            let submenu = Submenu::new(menu.title, true);
            fill(&submenu, &menu.entries, commands)?;
            bar.append(&submenu)?;
        }
        Ok(bar)
    }

    fn fill(
        parent: &Submenu,
        entries: &[Entry],
        commands: &mut HashMap<MenuId, Command>,
    ) -> muda::Result<()> {
        for entry in entries {
            let native: Box<dyn IsMenuItem> = match entry {
                Entry::Separator => Box::new(PredefinedMenuItem::separator()),
                Entry::System(system) => Box::new(predefined(*system)),
                Entry::Submenu(label, entries) => {
                    let submenu = Submenu::new(label, true);
                    fill(&submenu, entries, commands)?;
                    Box::new(submenu)
                }
                Entry::Item(item) => plain(item)?,
            };
            if let Entry::Item(item) = entry {
                commands.insert(native.id().clone(), item.command.clone());
            }
            parent.append(native.as_ref())?;
        }
        Ok(())
    }

    fn plain(item: &Item) -> muda::Result<Box<dyn IsMenuItem>> {
        let accelerator = item.shortcut.as_ref().and_then(|shortcut| {
            // Lowercase, because macOS reads an uppercase letter as Shift.
            let key = shortcut.logical_key.symbol_or_name().to_lowercase();
            let key = if key == "⏎" { "enter".into() } else { key };
            format!("Cmd+{key}")
                .parse::<KeyAccelerator>()
                .inspect_err(|e| log::warn!("shortcut of “{}”: {e}", item.label))
                .ok()
        });
        Ok(match item.checked {
            Some(checked) => {
                let native = CheckMenuItem::new(&item.label, item.enabled, checked, None);
                native.set_key_accelerator(accelerator)?;
                Box::new(native)
            }
            None => {
                let native = MenuItem::new(&item.label, item.enabled, None);
                native.set_key_accelerator(accelerator)?;
                Box::new(native)
            }
        })
    }

    fn predefined(item: System) -> PredefinedMenuItem {
        match item {
            System::About => PredefinedMenuItem::about(
                Some("About Conchiglia"),
                Some(
                    AboutMetadataBuilder::new()
                        .name(Some("Conchiglia"))
                        .version(Some(env!("CARGO_PKG_VERSION")))
                        .build(),
                ),
            ),
            System::Services => PredefinedMenuItem::services(None),
            System::Hide => PredefinedMenuItem::hide(Some("Hide Conchiglia")),
            System::HideOthers => PredefinedMenuItem::hide_others(None),
            System::ShowAll => PredefinedMenuItem::show_all(None),
            System::Minimize => PredefinedMenuItem::minimize(None),
            System::Zoom => PredefinedMenuItem::zoom(None),
        }
    }
}
