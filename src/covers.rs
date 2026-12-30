//! Cover art: custom images, a local cache, and downloads from GameTDB.
//!
//! Decoding and networking happen on two background threads, so the interface
//! never waits and cached covers never queue behind a slow download.

use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

use anyhow::{Context as _, Result};
use image::{RgbaImage, imageops};

use crate::store::write_atomic;

const THUMBNAIL: u32 = 320;
const MAX_DOWNLOAD: u64 = 8 * 1024 * 1024;
const RETRY_MISSING_AFTER: Duration = Duration::from_secs(7 * 24 * 3600);

pub struct Request {
    /// [`crate::library::Game::key`]
    pub key: String,
    /// Empty if the database cannot have it.
    pub game_code: String,
    pub download: bool,
    /// Only fill the cache, after everything that is on screen. There is no
    /// response.
    pub ahead: bool,
}

pub struct Response {
    pub key: String,
    pub cover: Option<RgbaImage>,
}

pub struct CoverLoader {
    requests: Sender<Request>,
    pub responses: Receiver<Response>,
    /// Turn off to abandon the downloads made ahead of time.
    pub download_ahead: Arc<AtomicBool>,
}

impl CoverLoader {
    /// `wake` is called whenever a response is ready.
    pub fn new(dir: PathBuf, wake: impl Fn() + Send + Clone + 'static) -> Self {
        let (requests, incoming) = channel::<Request>();
        let (to_network, downloads) = channel::<Request>();
        let (respond, responses) = channel();
        let download_ahead = Arc::new(AtomicBool::new(true));
        let ahead_allowed = download_ahead.clone();

        let reply = move |key: String, cover: Option<RgbaImage>| {
            let _ = respond.send(Response { key, cover });
            wake();
        };
        {
            let (dir, reply) = (dir.clone(), reply.clone());
            std::thread::spawn(move || {
                for request in incoming {
                    if request.ahead {
                        if needs_download(&dir, &request) {
                            let _ = to_network.send(request);
                        }
                        continue;
                    }
                    match load_local(&dir, &request) {
                        Some(cover) => reply(request.key, Some(cover)),
                        None if request.download && !request.game_code.is_empty() => {
                            let _ = to_network.send(request);
                        }
                        None => reply(request.key, None),
                    }
                }
            });
        }
        std::thread::spawn(move || {
            let agent: ureq::Agent = ureq::Agent::config_builder()
                .timeout_global(Some(Duration::from_secs(20)))
                .user_agent(concat!("conchiglia/", env!("CARGO_PKG_VERSION")))
                .build()
                .into();
            let mut waiting = VecDeque::new();
            loop {
                if waiting.is_empty() {
                    match downloads.recv() {
                        Ok(request) => waiting.push_back(request),
                        Err(_) => return,
                    }
                }
                while let Ok(request) = downloads.try_recv() {
                    waiting.push_back(request);
                }
                // What is on screen comes first.
                let next = waiting.iter().position(|r| !r.ahead).unwrap_or(0);
                let Some(request) = waiting.remove(next) else {
                    continue;
                };
                if request.ahead && !ahead_allowed.load(Ordering::Relaxed) {
                    continue;
                }
                let cover = download(&agent, &dir, &request.game_code).unwrap_or_else(|e| {
                    log::warn!("cover {}: {e:#}", request.game_code);
                    None
                });
                if request.ahead {
                    log::debug!("{} covers left to prepare", waiting.len());
                } else {
                    reply(request.key, cover);
                }
            }
        });
        Self {
            requests,
            responses,
            download_ahead,
        }
    }

    pub fn request(&self, request: Request) {
        let _ = self.requests.send(request);
    }
}

fn custom_path(dir: &Path, key: &str) -> PathBuf {
    dir.join("custom")
        .join(format!("{}.png", crate::rename::sanitize(key)))
}

fn cached_path(dir: &Path, code: &str) -> PathBuf {
    dir.join("cache").join(format!("{code}.jpg"))
}

/// Copies an image chosen by the user into the library.
pub fn set_custom(dir: &Path, key: &str, source: &Path) -> Result<()> {
    let image = decode(&fs::read(source)?).context("This file is not a PNG or JPEG image")?;
    let image = image::DynamicImage::from(image).thumbnail(1024, 1024);
    let mut png = std::io::Cursor::new(Vec::new());
    image.write_to(&mut png, image::ImageFormat::Png)?;
    write_atomic(&custom_path(dir, key), png.get_ref())?;
    Ok(())
}

pub fn has_custom(dir: &Path, key: &str) -> bool {
    custom_path(dir, key).exists()
}

pub fn remove_custom(dir: &Path, key: &str) -> std::io::Result<()> {
    fs::remove_file(custom_path(dir, key))
}

/// Keeps the image of a game whose key changes.
pub fn follow_custom(dir: &Path, from: &str, to: &str) -> std::io::Result<()> {
    if has_custom(dir, from) && !has_custom(dir, to) {
        fs::rename(custom_path(dir, from), custom_path(dir, to))?;
    }
    Ok(())
}

fn load_local(dir: &Path, request: &Request) -> Option<RgbaImage> {
    let mut paths = vec![custom_path(dir, &request.key)];
    if !request.game_code.is_empty() {
        paths.push(cached_path(dir, &request.game_code));
    }
    paths
        .iter()
        .find_map(|p| Some((p, decode(&fs::read(p).ok()?)?)))
        .map(|(path, image)| {
            log::debug!("cover {} from {}", request.key, path.display());
            prepare(image)
        })
}

fn decode(bytes: &[u8]) -> Option<RgbaImage> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    reader.limits(limits);
    Some(reader.decode().ok()?.into_rgba8())
}

/// Makes it as small as it is shown.
fn prepare(image: RgbaImage) -> RgbaImage {
    let scale = f64::from(THUMBNAIL) / f64::from(image.width().max(image.height()));
    if scale >= 1.0 {
        return image;
    }
    let size = |n: u32| ((f64::from(n) * scale).round() as u32).max(1);
    imageops::thumbnail(&image, size(image.width()), size(image.height()))
}

/// GameTDB files covers by language; try the likeliest folder first.
fn regions(code: &str) -> &'static [&'static str] {
    match code.as_bytes().get(3) {
        Some(b'E') => &["US", "EN"],
        Some(b'J') => &["JA"],
        Some(b'K') => &["KO"],
        Some(b'I') => &["IT", "EN"],
        Some(b'F') => &["FR", "EN"],
        Some(b'D') => &["DE", "EN"],
        Some(b'S') => &["ES", "EN"],
        Some(b'H') => &["NL", "EN"],
        Some(b'U') => &["AU", "EN"],
        _ => &["EN", "US", "FR", "DE", "ES", "IT"],
    }
}

fn recently_missing(marker: &Path) -> bool {
    fs::metadata(marker)
        .and_then(|m| m.modified())
        .is_ok_and(|t| t.elapsed().is_ok_and(|age| age < RETRY_MISSING_AFTER))
}

fn needs_download(dir: &Path, request: &Request) -> bool {
    let cached = cached_path(dir, &request.game_code);
    !request.game_code.is_empty()
        && !has_custom(dir, &request.key)
        && !cached.exists()
        && !recently_missing(&cached.with_extension("missing"))
}

/// `Ok(None)` means the site has no cover, which is remembered for a while.
/// Network failures are errors and will be retried at the next launch.
fn download(agent: &ureq::Agent, dir: &Path, code: &str) -> Result<Option<RgbaImage>> {
    let path = cached_path(dir, code);
    // It may have arrived while this request was waiting.
    if let Some(image) = fs::read(&path).ok().and_then(|b| decode(&b)) {
        return Ok(Some(prepare(image)));
    }
    let missing = path.with_extension("missing");
    if recently_missing(&missing) {
        log::debug!("cover {code}: known to be missing, not asking again yet");
        return Ok(None);
    }
    for region in regions(code) {
        let url = format!("https://art.gametdb.com/ds/coverM/{region}/{code}.jpg");
        let started = std::time::Instant::now();
        let mut response = match agent.get(&url).call() {
            Ok(response) => response,
            Err(ureq::Error::StatusCode(404)) => {
                log::debug!("GET {url}: not found ({:.0?})", started.elapsed());
                continue;
            }
            Err(error) => return Err(error.into()),
        };
        let bytes = response
            .body_mut()
            .with_config()
            .limit(MAX_DOWNLOAD)
            .read_to_vec()?;
        log::debug!(
            "GET {url}: {} bytes ({:.0?})",
            bytes.len(),
            started.elapsed()
        );
        if let Some(image) = decode(&bytes) {
            write_atomic(&path, &bytes)?;
            let _ = fs::remove_file(&missing);
            return Ok(Some(prepare(image)));
        }
    }
    write_atomic(&missing, b"")?;
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_covers_win_over_the_cache() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("in.png");
        RgbaImage::from_pixel(640, 320, image::Rgba([255, 0, 0, 255]))
            .save(&source)
            .unwrap();
        set_custom(dir.path(), "AMCE-0001", &source).unwrap();
        assert!(has_custom(dir.path(), "AMCE-0001"));

        let loader = CoverLoader::new(dir.path().to_owned(), || {});
        let ask = |key: &str| {
            loader.request(Request {
                key: key.into(),
                game_code: "AMCE".into(),
                download: false,
                ahead: false,
            });
            let wait = Duration::from_secs(10);
            loader.responses.recv_timeout(wait).unwrap().cover
        };
        let cover = ask("AMCE-0001").unwrap();
        assert_eq!(cover.dimensions(), (320, 160));
        assert_eq!(cover.get_pixel(5, 5).0, [255, 0, 0, 255]);
        assert!(ask("AMCE-0002").is_none());

        follow_custom(dir.path(), "AMCE-0001", "AMCE-0003").unwrap();
        assert!(ask("AMCE-0001").is_none() && ask("AMCE-0003").is_some());
        remove_custom(dir.path(), "AMCE-0003").unwrap();
        assert!(ask("AMCE-0003").is_none());
    }

    #[test]
    fn rejects_files_that_are_not_images() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("fake.png");
        fs::write(&source, "hello").unwrap();
        assert!(set_custom(dir.path(), "K", &source).is_err());
    }
}
