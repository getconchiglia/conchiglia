//! Launches games in an external emulator and measures how long they run.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};
use serde::{Deserialize, Serialize};

use crate::nds::Console;
use crate::playing::{self, Program as _};

const FOCUS_TIMEOUT: Duration = Duration::from_secs(8);
/// How often to look for a program that is not our child.
const LOOK_EVERY: Duration = Duration::from_secs(1);

pub struct Session {
    pub key: String,
    /// The save slot that is played.
    pub slot: u8,
    program: Program,
    started: Instant,
    /// Still waiting for the emulator's window to come to the front.
    focusing: bool,
}

enum Program {
    Ours(Child),
    /// Started before Conchiglia was closed, and last seen at that time.
    Old(Process, Instant),
}

impl Session {
    pub fn start(emulator: &Path, rom: &Path, key: String, slot: u8) -> Result<Self> {
        let program = executable(emulator);
        // Emulators may resolve paths against their own folder.
        let rom = std::path::absolute(rom)?;
        log::info!("launching {} {}", program.display(), rom.display());
        let child = Command::new(&program)
            .arg(rom)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .with_context(|| format!("Could not start {}", program.display()))?;
        log::debug!("emulator started with process id {}", child.id());
        allow_focus(child.id());
        Ok(Self {
            key,
            slot,
            program: Program::Ours(child),
            started: Instant::now(),
            focusing: true,
        })
    }

    /// Goes on with a game that was already running.
    pub fn adopt(emulator: Process, key: String, slot: u8) -> Self {
        log::info!("{key} is still running");
        Self {
            key,
            slot,
            program: Program::Old(emulator, Instant::now()),
            started: Instant::now(),
            focusing: false,
        }
    }

    /// The emulator, to recognize it after Conchiglia was closed.
    pub fn process(&self) -> Option<Process> {
        match &self.program {
            Program::Ours(child) => Process::new(child.id()),
            Program::Old(process, _) => Some(process.clone()),
        }
    }

    pub fn is_running(&mut self) -> bool {
        let child = match &mut self.program {
            Program::Ours(child) => child,
            Program::Old(_, seen) if seen.elapsed() < LOOK_EVERY => return true,
            Program::Old(process, seen) => {
                *seen = Instant::now();
                return process.is_running();
            }
        };
        match child.try_wait() {
            Ok(None) => true,
            Ok(Some(status)) => {
                log::info!("emulator closed after {:.0?}: {status}", self.elapsed());
                false
            }
            Err(error) => {
                log::warn!("lost track of the emulator: {error}");
                false
            }
        }
    }

    /// Brings the emulator to the front. Its window takes a moment to appear,
    /// so call this repeatedly for as long as it returns `true`.
    pub fn keep_focusing(&mut self) -> bool {
        if let Program::Ours(child) = &self.program
            && self.focusing
        {
            if bring_to_front(child.id()) {
                log::debug!("the emulator has the focus after {:.0?}", self.elapsed());
                self.focusing = false;
            } else if self.elapsed() > FOCUS_TIMEOUT {
                log::debug!("gave up moving the focus to the emulator");
                self.focusing = false;
            }
        }
        self.focusing
    }

    pub fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }
}

/// A program that may go on after Conchiglia is closed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Process {
    id: u32,
    /// Tells it apart from a later one with the same number.
    started: String,
}

impl Process {
    pub fn new(id: u32) -> Option<Self> {
        let started = started(id)?;
        Some(Self { id, started })
    }
}

impl playing::Program for Process {
    fn is_running(&self) -> bool {
        started(self.id).as_ref() == Some(&self.started)
    }
}

/// When a program was started, in the terms of the system. `None` if it has ended.
#[cfg(target_os = "linux")]
fn started(id: u32) -> Option<String> {
    let status = std::fs::read_to_string(format!("/proc/{id}/stat")).ok()?;
    // The second field is a name in parentheses, which may contain anything.
    let (_, fields) = status.rsplit_once(") ")?;
    fields.split(' ').nth(22 - 3).map(str::to_owned)
}

#[cfg(all(unix, not(target_os = "linux")))]
fn started(id: u32) -> Option<String> {
    let mut command = Command::new("/bin/ps");
    command.args(["-o", "lstart=", "-p", &id.to_string()]);
    let output = command.env("LC_ALL", "C").env("TZ", "UTC").output().ok()?;
    let text = String::from_utf8(output.stdout).ok()?;
    Some(text.trim().to_owned()).filter(|t| !t.is_empty())
}

#[cfg(windows)]
fn started(id: u32) -> Option<String> {
    use std::ffi::c_void;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn OpenProcess(access: u32, inherit: i32, id: u32) -> *mut c_void;
        fn WaitForSingleObject(process: *mut c_void, milliseconds: u32) -> u32;
        /// The times are pairs of 32-bit numbers, the lower one first.
        fn GetProcessTimes(
            process: *mut c_void,
            created: *mut u64,
            exited: *mut u64,
            kernel: *mut u64,
            user: *mut u64,
        ) -> i32;
        fn CloseHandle(process: *mut c_void) -> i32;
    }
    const SYNCHRONIZE: u32 = 0x0010_0000;
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const WAIT_TIMEOUT: u32 = 258;

    // SAFETY: the handle is used only if it is valid, and closed once. The pointers
    // refer to variables that outlive the call.
    unsafe {
        let access = SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION;
        let process = OpenProcess(access, 0, id);
        if process.is_null() {
            return None;
        }
        let is_running = WaitForSingleObject(process, 0) == WAIT_TIMEOUT;
        let [mut created, mut exited, mut kernel, mut user] = [0; 4];
        let is_known =
            GetProcessTimes(process, &mut created, &mut exited, &mut kernel, &mut user) != 0;
        CloseHandle(process);
        (is_running && is_known).then(|| created.to_string())
    }
}

/// Asks macOS to activate the emulator. Returns whether it is active.
#[cfg(target_os = "macos")]
fn bring_to_front(process: u32) -> bool {
    use objc2::{MainThreadMarker, runtime::NSObjectProtocol, sel};
    use objc2_app_kit::{NSApplication, NSApplicationActivationOptions, NSRunningApplication};

    let Ok(process) = process.try_into() else {
        return true;
    };
    let Some(emulator) = NSRunningApplication::runningApplicationWithProcessIdentifier(process)
    else {
        return false; // Not registered with the system yet.
    };
    if emulator.isActive() {
        return true;
    }
    if emulator.isFinishedLaunching() {
        // Since macOS 14 the active app has to give way first.
        if let Some(main_thread) = MainThreadMarker::new() {
            let us = NSApplication::sharedApplication(main_thread);
            if us.respondsToSelector(sel!(yieldActivationToApplication:)) {
                us.yieldActivationToApplication(&emulator);
            }
        }
        emulator.activateWithOptions(NSApplicationActivationOptions::ActivateAllWindows);
    }
    false
}

/// Elsewhere, a program started by the active one gets the focus by itself.
#[cfg(not(target_os = "macos"))]
fn bring_to_front(_process: u32) -> bool {
    true
}

/// Windows only lets another process take the focus with our permission.
#[cfg(windows)]
fn allow_focus(process: u32) {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn AllowSetForegroundWindow(process: u32) -> i32;
    }
    // SAFETY: plain Win32 call without pointers; failure is harmless.
    unsafe { AllowSetForegroundWindow(process) };
}

#[cfg(not(windows))]
fn allow_focus(_process: u32) {}

/// Resolves a macOS `.app` bundle to the binary inside it. Running that
/// directly, instead of through `open`, lets us see when it exits.
fn executable(path: &Path) -> PathBuf {
    if path.extension().is_none_or(|e| e != "app") {
        return path.to_owned();
    }
    let folder = path.join("Contents/MacOS");
    let named = folder.join(path.file_stem().unwrap_or_default());
    if named.is_file() {
        return named;
    }
    std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .find(|p| p.is_file())
        .unwrap_or_else(|| path.to_owned())
}

/// Emulators that take a game as their argument, the preferred one first: the names
/// of their apps on macOS, and those of their programs.
fn known(console: Console) -> [&'static [&'static str]; 2] {
    match console {
        Console::Ds => [&["melonDS", "DeSmuME"], &["melonDS", "melonds", "desmume"]],
        Console::Gba => [
            &["mGBA", "visualboyadvance-m"],
            &["mgba-qt", "mGBA", "mgba", "visualboyadvance-m"],
        ],
    }
}

/// Looks for an emulator in the usual places.
pub fn detect(console: Console) -> Option<PathBuf> {
    let [apps, programs] = known(console);
    let mut candidates = Vec::new();
    if cfg!(target_os = "macos") {
        let folders = [
            Some(PathBuf::from("/Applications")),
            dirs::home_dir().map(|h| h.join("Applications")),
        ];
        for folder in folders.into_iter().flatten() {
            candidates.extend(apps.iter().map(|name| folder.join(format!("{name}.app"))));
        }
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    for folder in std::env::split_paths(&path) {
        for name in programs {
            candidates.push(folder.join(format!("{name}{}", std::env::consts::EXE_SUFFIX)));
        }
    }
    candidates.into_iter().find(|p| p.exists())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn tracks_a_process_until_it_exits() {
        let sleep = Path::new("/bin/sleep");
        let mut session = Session::start(sleep, sleep, "k".into(), 0).unwrap();
        // `sleep /bin/sleep` is an invalid interval, so it quits at once.
        for _ in 0..100 {
            if !session.is_running() {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("the process exit was not noticed");
    }

    #[test]
    fn reports_a_missing_emulator() {
        assert!(Session::start(Path::new("/nope/x"), Path::new("a"), "k".into(), 0).is_err());
    }

    #[test]
    fn recognizes_a_program_later() {
        let mut child = Command::new("/bin/sleep").arg("60").spawn().unwrap();
        let process = Process::new(child.id()).unwrap();
        assert!(process.is_running());
        let other = Process {
            started: "earlier".into(),
            ..process.clone()
        };
        assert!(!other.is_running());
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(!process.is_running());
    }
}
