//! The webcam, open only as long as a connection code is looked for. What it sees never
//! leaves the memory of the program.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;

use image::{RgbaImage, imageops};

use crate::qr::{self, Found};

/// Why there is nothing to see.
#[derive(Clone, Debug, PartialEq)]
pub enum Problem {
    /// There is no webcam.
    Absent,
    /// The system does not let the program use it.
    Denied,
    /// In the words of the system.
    Other(String),
}

impl Problem {
    /// For the user.
    pub fn text(&self) -> String {
        match self {
            Self::Absent => "No webcam was found.".into(),
            Self::Denied => {
                let place = if cfg!(target_os = "macos") {
                    "System Settings, under Privacy & Security"
                } else {
                    "the settings of the system"
                };
                format!("Conchiglia may not use the webcam. This can be changed in {place}.")
            }
            Self::Other(problem) => format!("The webcam does not work: {problem}"),
        }
    }
}

#[derive(Default)]
struct Shared {
    closed: AtomicBool,
    /// The latest one that was not shown yet.
    picture: Mutex<Option<RgbaImage>>,
    found: Mutex<Option<Found>>,
    problem: Mutex<Option<Problem>>,
}

fn take<T>(place: &Mutex<Option<T>>) -> Option<T> {
    place.lock().unwrap_or_else(PoisonError::into_inner).take()
}

fn put<T>(place: &Mutex<Option<T>>, value: T) {
    *place.lock().unwrap_or_else(PoisonError::into_inner) = Some(value);
}

/// An open webcam. Dropping it turns the webcam off.
pub struct Camera(Arc<Shared>);

impl Camera {
    /// `wake` is called whenever there is something new.
    pub fn open(wake: impl Fn() + Send + 'static) -> Self {
        Self::with(system::watch, wake)
    }

    /// `watch` gives the pictures one after the other, until it is told to stop.
    fn with(
        watch: impl FnOnce(&dyn Fn() -> bool, &mut dyn FnMut(RgbaImage)) -> Result<(), Problem>
        + Send
        + 'static,
        wake: impl Fn() + Send + 'static,
    ) -> Self {
        let shared = Arc::new(Shared::default());
        let seen = shared.clone();
        thread::spawn(move || {
            log::info!("turning the webcam on");
            let is_open = || !seen.closed.load(Ordering::Relaxed);
            let result = watch(&is_open, &mut |picture| {
                let found = qr::find(&imageops::grayscale(&picture));
                if found != Found::Nothing {
                    put(&seen.found, found);
                }
                put(&seen.picture, picture);
                wake();
            });
            log::info!("the webcam is off");
            if let Err(problem) = result {
                log::warn!("webcam: {problem:?}");
                put(&seen.problem, problem);
                wake();
            }
        });
        Self(shared)
    }

    /// What it sees, if that is new.
    pub fn picture(&self) -> Option<RgbaImage> {
        take(&self.0.picture)
    }

    /// The code it has seen since the last time.
    pub fn found(&self) -> Option<Found> {
        take(&self.0.found)
    }

    /// What went wrong, once.
    pub fn problem(&self) -> Option<Problem> {
        take(&self.0.problem)
    }
}

impl Drop for Camera {
    fn drop(&mut self) {
        self.0.closed.store(true, Ordering::Relaxed);
    }
}

/// From four bytes for each pixel, blue first, in rows that may be longer than the picture.
#[cfg(any(target_os = "macos", test))]
fn from_bgra(bytes: &[u8], width: usize, height: usize, row: usize) -> Option<RgbaImage> {
    if width == 0 || row < width * 4 {
        return None;
    }
    let rows = bytes.chunks(row).take(height);
    let pixels = rows.flat_map(|row| row[..(width * 4).min(row.len())].as_chunks::<4>().0);
    let rgba = pixels.flat_map(|p| [p[2], p[1], p[0], 255]).collect();
    RgbaImage::from_raw(width as u32, height as u32, rgba)
}

#[cfg(target_os = "macos")]
#[path = "camera/macos.rs"]
mod system;

#[cfg(not(target_os = "macos"))]
#[path = "camera/others.rs"]
mod system;

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;
    use std::time::Duration;

    const WAIT: Duration = Duration::from_secs(10);

    #[test]
    fn shows_what_it_sees_until_it_is_dropped() {
        let (wake, woken) = channel();
        let (end, ended) = channel();
        let camera = Camera::with(
            move |is_open, give| {
                while is_open() {
                    give(RgbaImage::new(8, 6));
                    thread::sleep(Duration::from_millis(1));
                }
                end.send(()).unwrap();
                Ok(())
            },
            move || {
                wake.send(()).ok();
            },
        );
        woken.recv_timeout(WAIT).unwrap();
        assert_eq!(camera.picture().unwrap().dimensions(), (8, 6));
        assert!(camera.found().is_none() && camera.problem().is_none());
        drop(camera);
        ended.recv_timeout(WAIT).unwrap();
    }

    #[test]
    fn says_what_is_wrong() {
        let (wake, woken) = channel();
        let camera = Camera::with(
            |_, _| Err(Problem::Absent),
            move || {
                wake.send(()).ok();
            },
        );
        woken.recv_timeout(WAIT).unwrap();
        assert_eq!(camera.problem(), Some(Problem::Absent));
        assert_eq!(camera.problem(), None);
    }

    #[test]
    fn puts_colors_in_order() {
        // Two pixels in each row, and some bytes that mean nothing.
        let bytes = [
            [3, 2, 1, 0, 6, 5, 4, 0, 99, 99],
            [9, 8, 7, 0, 12, 11, 10, 0, 99, 99],
        ];
        let picture = from_bgra(bytes.as_flattened(), 2, 2, 10).unwrap();
        assert_eq!(picture.get_pixel(1, 0).0, [4, 5, 6, 255]);
        assert_eq!(picture.get_pixel(0, 1).0, [7, 8, 9, 255]);
        assert!(from_bgra(&[0; 8], 2, 2, 10).is_none());
        assert!(from_bgra(&[], 0, 0, 0).is_none());
    }
}
