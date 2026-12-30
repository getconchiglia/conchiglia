//! Finds the connection code of a server in pictures: those of the webcam, or one that the
//! user has saved or copied.

use image::{GrayImage, imageops};
use quircs::Quirc;

use crate::cloud::Account;

/// What there is in a picture.
#[derive(Clone, Debug, PartialEq)]
pub enum Found {
    Nothing,
    /// A code that is for something else.
    Other,
    Account(Account),
}

/// Reads the codes in a picture. One that connects to a server wins.
pub fn find(picture: &GrayImage) -> Found {
    let size = (picture.width() as usize, picture.height() as usize);
    if size.0 == 0 || size.1 == 0 {
        return Found::Nothing;
    }
    let mut reader = Quirc::default();
    let mut found = Found::Nothing;
    for code in reader.identify(size.0, size.1, picture.as_raw()) {
        let Some(data) = code.ok().and_then(|code| code.decode().ok()) else {
            continue;
        };
        let text = String::from_utf8(data.payload).ok();
        match text.as_deref().and_then(Account::from_code) {
            Some(account) => return Found::Account(account),
            None => found = Found::Other,
        }
    }
    found
}

/// The same for a picture of any size. The code may be a small part of a whole screen, or
/// a few pixels wide.
pub fn find_in_file(picture: &GrayImage) -> Found {
    const LARGEST: u32 = 2400;
    let (width, height) = picture.dimensions();
    let longest = width.max(height).max(1);
    let scaled = |scale: f32| {
        let size = |n: u32| ((n as f32 * scale) as u32).max(1);
        imageops::thumbnail(picture, size(width), size(height))
    };
    let mut best = Found::Nothing;
    let shrunk = LARGEST as f32 / longest as f32;
    for scale in [1.0, 0.5, 3.0] {
        let scale = scale * shrunk.min(1.0);
        if scale > 1.0 && longest as f32 * scale > LARGEST as f32 {
            continue;
        }
        let found = if scale == 1.0 {
            find(picture)
        } else if scale > 1.0 {
            let (width, height) = (width * 3, height * 3);
            let filter = imageops::FilterType::Nearest;
            find(&imageops::resize(picture, width, height, filter))
        } else {
            find(&scaled(scale))
        };
        match found {
            Found::Account(_) => return found,
            Found::Other => best = found,
            Found::Nothing => {}
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Luma;
    use qrcodegen::{QrCode, QrCodeEcc};

    const CODE: &str = "conchiglia:http://192.168.1.5:8766#ada:abcde-fghij-kmnpq-rstuv-wxyz2-34567";

    /// Random numbers, always the same.
    fn noise(seed: &mut u32) -> f32 {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 17;
        *seed ^= *seed << 5;
        *seed as f32 / u32::MAX as f32
    }

    /// A code on a phone, as a webcam may see it: turned, seen from one side, with little
    /// light and with noise. `size` is that of a module in pixels.
    fn photo(
        text: &str,
        (width, height): (u32, u32),
        size: f32,
        turn: f32,
        tilt: f32,
    ) -> GrayImage {
        let code = QrCode::encode_text(text, QrCodeEcc::Low).unwrap();
        let middle = code.size() as f32 / 2.0;
        let (sin, cos) = turn.sin_cos();
        let mut seed = 7;
        GrayImage::from_fn(width, height, |x, y| {
            let x = x as f32 - width as f32 / 2.0;
            let y = y as f32 - height as f32 / 2.0;
            let far = size * (1.0 + tilt * x / width as f32);
            let (x, y) = ((x * cos - y * sin) / far, (x * sin + y * cos) / far);
            let at = |v: f32| (v + middle).floor() as i32;
            let light = if x.abs().max(y.abs()) > middle + 4.0 {
                0.15
            } else if code.get_module(at(x), at(y)) {
                0.1
            } else {
                0.7
            };
            Luma([((light + noise(&mut seed) * 0.1) * 255.0) as u8])
        })
    }

    #[test]
    fn reads_what_a_webcam_sees() {
        for (size, turn, tilt) in [(4.0, 0.0, 0.0), (6.0, 0.3, 0.2), (12.0, -0.5, 0.3)] {
            let Found::Account(account) = find(&photo(CODE, (1280, 720), size, turn, tilt)) else {
                panic!("not found with {size} {turn} {tilt}");
            };
            assert_eq!(account.server, "http://192.168.1.5:8766");
            assert_eq!(account.user, "ada");
        }
    }

    #[test]
    fn reads_pictures_of_any_size() {
        for (size, side) in [(1.0, 60), (2.0, 110), (30.0, 1500), (40.0, 5200)] {
            let found = find_in_file(&photo(CODE, (side, side), size, 0.0, 0.0));
            assert!(matches!(found, Found::Account(_)), "{size} {side}");
        }
    }

    #[test]
    fn tells_other_codes_and_other_pictures_apart() {
        let other = photo("https://example.com", (640, 480), 6.0, 0.0, 0.0);
        assert_eq!(find(&other), Found::Other);
        assert_eq!(find(&GrayImage::new(0, 0)), Found::Nothing);
        assert_eq!(find_in_file(&GrayImage::new(1, 9000)), Found::Nothing);
        let mut seed = 1;
        let snow = |_, _| Luma([(noise(&mut seed) * 255.0) as u8]);
        assert_eq!(find(&GrayImage::from_fn(640, 480, snow)), Found::Nothing);
    }
}
