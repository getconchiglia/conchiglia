//! Plays the interface sounds.
//!
//! Playback runs on its own thread, which releases the audio device after a
//! while without sounds so that an idle app costs nothing.

use std::collections::HashMap;
use std::num::NonZero;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

use rodio::buffer::SamplesBuffer;
use rodio::cpal::BufferSize;
use rodio::{DeviceSinkBuilder, MixerDeviceSink};

pub use conchiglia_core::sound::{SAMPLE_RATE, Sound, render};

/// Small enough for a click to feel immediate (about 11 ms).
const BUFFER_FRAMES: u32 = 512;
const RELEASE_DEVICE_AFTER: Duration = Duration::from_secs(20);
const TOO_LATE: Duration = Duration::from_millis(120);
const RETRY_DEVICE_AFTER: Duration = Duration::from_secs(30);

pub struct Player {
    requests: Sender<Request>,
}

struct Request {
    /// `None` only gets the device ready.
    sound: Option<Sound>,
    volume: f32,
    at: Instant,
}

impl Default for Player {
    fn default() -> Self {
        Self::new()
    }
}

impl Player {
    pub fn new() -> Self {
        let (requests, incoming) = channel();
        std::thread::spawn(move || run(&incoming));
        Self { requests }
    }

    /// `volume` goes from 0 to 1.
    pub fn play(&self, sound: Sound, volume: f32) {
        self.send(Some(sound), volume);
    }

    /// Opens the audio device ahead of time, which can take a few tenths of a
    /// second, so that the first sound is not late.
    pub fn warm_up(&self) {
        self.send(None, 0.0);
    }

    fn send(&self, sound: Option<Sound>, volume: f32) {
        let at = Instant::now();
        let _ = self.requests.send(Request { sound, volume, at });
    }
}

fn run(requests: &Receiver<Request>) {
    let mut device: Option<MixerDeviceSink> = None;
    let mut failed: Option<Instant> = None;
    let mut rendered: HashMap<Sound, Vec<f32>> = HashMap::new();
    loop {
        let request = match requests.recv_timeout(RELEASE_DEVICE_AFTER) {
            Ok(request) => request,
            Err(RecvTimeoutError::Disconnected) => return,
            Err(RecvTimeoutError::Timeout) => {
                if device.take().is_some() {
                    log::debug!("released the audio device");
                }
                // Now sleep for as long as it takes.
                match requests.recv() {
                    Ok(request) => request,
                    Err(_) => return,
                }
            }
        };
        if device.is_none() && failed.is_none_or(|at| at.elapsed() > RETRY_DEVICE_AFTER) {
            match open_device() {
                Ok(opened) => {
                    device = Some(opened);
                    failed = None;
                }
                Err(error) => {
                    log::warn!("sounds are unavailable: {error}");
                    failed = Some(Instant::now());
                }
            }
        }
        let (Some(device), Some(sound)) = (&device, request.sound) else {
            continue;
        };
        // Sounds that piled up while the device was opening would all start at
        // once, long after what they belong to.
        if request.at.elapsed() > TOO_LATE {
            continue;
        }
        let samples = rendered.entry(sound).or_insert_with(|| render(sound));
        // Squared, because loudness is not perceived linearly.
        let gain = request.volume.clamp(0.0, 1.0).powi(2);
        let samples: Vec<f32> = samples.iter().map(|s| s * gain).collect();
        device.mixer().add(SamplesBuffer::new(
            const { NonZero::new(2).unwrap() },
            const { NonZero::new(SAMPLE_RATE).unwrap() },
            samples,
        ));
    }
}

fn open_device() -> Result<MixerDeviceSink, rodio::DeviceSinkError> {
    let mut device = DeviceSinkBuilder::from_default_device()?
        .with_buffer_size(BufferSize::Fixed(BUFFER_FRAMES))
        .open_sink_or_fallback()?;
    device.log_on_drop(false);
    log::debug!("opened the audio device: {:?}", device.config());
    Ok(device)
}
