//! The webcam on Windows, through Media Foundation, and on Linux, through Video4Linux.

use std::time::{Duration, Instant};

use image::RgbaImage;
use nokhwa::pixel_format::RgbAFormat;
use nokhwa::utils::{
    ApiBackend, CameraFormat, FrameFormat, RequestedFormat, RequestedFormatType, Resolution,
};
use nokhwa::{Buffer, Camera, NokhwaError};

use super::Problem;

/// How long there may be nothing to see.
const PATIENCE: Duration = Duration::from_secs(12);

fn problem(error: &NokhwaError) -> Problem {
    let text = error.to_string();
    let lower = text.to_lowercase();
    let is_denied = ["permission denied", "access is denied", "0x80070005"]
        .iter()
        .any(|words| lower.contains(words));
    if is_denied {
        Problem::Denied
    } else {
        Problem::Other(text)
    }
}

fn picture(buffer: &Buffer) -> Option<RgbaImage> {
    if buffer.source_frame_format() == FrameFormat::MJPEG {
        let jpeg = image::ImageFormat::Jpeg;
        let picture = image::load_from_memory_with_format(buffer.buffer(), jpeg);
        return picture.ok().map(|p| p.into_rgba8());
    }
    let Resolution { width_x, height_y } = buffer.resolution();
    let picture = buffer.decode_image::<RgbAFormat>().ok()?;
    RgbaImage::from_raw(width_x, height_y, picture.into_raw())
}

pub fn watch(is_open: &dyn Fn() -> bool, give: &mut dyn FnMut(RgbaImage)) -> Result<(), Problem> {
    const FORMATS: [FrameFormat; 4] = [
        FrameFormat::YUYV,
        FrameFormat::NV12,
        FrameFormat::MJPEG,
        FrameFormat::GRAY,
    ];
    let cameras = nokhwa::query(ApiBackend::Auto).map_err(|e| problem(&e))?;
    let first = cameras.first().ok_or(Problem::Absent)?;
    // The first format that the webcam has something like.
    let mut opened = Err(Problem::Absent);
    for format in FORMATS {
        let wanted = CameraFormat::new(Resolution::new(1280, 720), format, 30);
        let wanted = RequestedFormatType::Closest(wanted);
        let wanted = RequestedFormat::with_formats(wanted, &FORMATS);
        opened = Camera::new(first.index().clone(), wanted).map_err(|e| problem(&e));
        if opened.is_ok() {
            break;
        }
    }
    let mut camera = opened?;
    camera.open_stream().map_err(|e| problem(&e))?;
    let mut last = Instant::now();
    let mut result = Ok(());
    while is_open() {
        let failure = match camera.frame() {
            Ok(buffer) => match picture(&buffer) {
                Some(picture) => {
                    last = Instant::now();
                    give(picture);
                    continue;
                }
                None => Problem::Other("its pictures cannot be read".into()),
            },
            Err(error) => problem(&error),
        };
        // The first pictures of many webcams are not whole.
        if last.elapsed() > PATIENCE {
            result = Err(failure);
            break;
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    let _ = camera.stop_stream();
    result
}
