//! Recognizes GBA games in the background, since each has to be read whole. What is known
//! about them is in [`conchiglia_core::keys`].

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;

use conchiglia_core::keys::Unread;
pub use conchiglia_core::keys::{Keys, Reading, is_needed};

use crate::library::Game;

/// Connects a thread that works in the background with those who wait for it.
#[derive(Default)]
pub struct Watch {
    reading: Mutex<Option<Reading>>,
    stopped: AtomicBool,
}

impl Watch {
    fn lock(&self) -> MutexGuard<'_, Option<Reading>> {
        self.reading.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// How far it is, while it is reading games.
    pub fn reading(&self) -> Option<Reading> {
        *self.lock()
    }

    pub fn stop(&self) {
        self.stopped.store(true, Ordering::Relaxed);
    }

    pub fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::Relaxed)
    }

    /// See [`Keys::recognize`].
    pub fn recognize<'a>(
        &self,
        keys: &Keys,
        games: impl IntoIterator<Item = &'a mut Game>,
        wake: impl Fn(),
    ) -> Unread {
        let unread = keys.recognize(games, |reading, _| {
            *self.lock() = Some(*reading);
            wake();
            !self.is_stopped()
        });
        *self.lock() = None;
        unread
    }
}

/// A game that is being read. Dropping this puts an end to it.
pub struct Recognition {
    pub game: PathBuf,
    watch: Arc<Watch>,
    result: Receiver<Option<String>>,
}

impl Recognition {
    pub fn start(keys: Arc<Keys>, mut game: Game, wake: impl Fn() + Send + 'static) -> Self {
        let (sender, result) = channel();
        let watch = Arc::new(Watch::default());
        let started = Self {
            game: game.path.clone(),
            watch: watch.clone(),
            result,
        };
        thread::spawn(move || {
            watch.recognize(&keys, [&mut game], &wake);
            let _ = sender.send(game.shared_key);
            wake();
        });
        started
    }

    pub fn reading(&self) -> Option<Reading> {
        self.watch.reading()
    }

    /// `None` as long as it is running. Then the key of the game, if it could be read.
    pub fn result(&self) -> Option<Option<String>> {
        match self.result.try_recv() {
            Ok(key) => Some(key),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(None),
        }
    }
}

impl Drop for Recognition {
    fn drop(&mut self) {
        self.watch.stop();
    }
}

/// How long something still takes, for people.
pub fn time_left(reading: &Reading) -> String {
    match reading.left.map(|left| left.as_secs()) {
        None => String::new(),
        Some(0..=1) => "a moment left".into(),
        Some(seconds @ ..60) => format!("about {seconds} s left"),
        Some(seconds) => format!("about {} min left", seconds.div_ceil(60)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use conchiglia_core::gba::synthetic_rom;
    use std::fs;
    use std::time::Duration;

    #[test]
    fn recognizes_a_game_in_the_background() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a.gba");
        fs::write(&path, synthetic_rom("T", "ABCE")).unwrap();
        let game = Game::load(path.clone()).unwrap();
        let keys = Arc::new(Keys::load(folder.path().join("keys.jsonl")));
        let (sender, wakes) = channel();
        let wake = move || {
            let _ = sender.send(());
        };
        let recognition = Recognition::start(keys.clone(), game.clone(), wake);
        while wakes.recv().is_ok() {}
        let key = recognition.result().unwrap().unwrap();
        assert!(key.starts_with("gba:ABCE-"));
        assert_eq!(keys.known(&path), Some(key));
        assert_eq!(recognition.reading(), None);

        let mut game = game;
        game.path = folder.path().join("none.gba");
        let recognition = Recognition::start(keys, game, || {});
        let result = loop {
            match recognition.result() {
                Some(result) => break result,
                None => thread::sleep(Duration::from_millis(1)),
            }
        };
        assert_eq!(result, None);
    }

    #[test]
    fn tells_how_long_it_takes() {
        let left = |seconds: Option<u64>| {
            time_left(&Reading {
                left: seconds.map(Duration::from_secs),
                ..Default::default()
            })
        };
        assert_eq!(left(None), "");
        assert_eq!(left(Some(1)), "a moment left");
        assert_eq!(left(Some(59)), "about 59 s left");
        assert_eq!(left(Some(61)), "about 2 min left");
    }
}
