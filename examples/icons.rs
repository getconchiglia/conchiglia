//! Draws the icons of the installers and of the Windows program in `packaging/icons`:
//! `cargo run --example icons`

use std::fs;
use std::io::{self, Cursor};
use std::path::Path;

use conchiglia_core::icon::{ROUND, paint};
use image::{ImageFormat, RgbaImage};

/// Names and sides. `@2x` is for screens with twice the pixels.
const PNG: [(&str, u32); 5] = [
    ("32x32", 32),
    ("128x128", 128),
    ("128x128@2x", 256),
    ("256x256@2x", 512),
    ("512x512@2x", 1024),
];
const ICO: [u32; 6] = [16, 24, 32, 48, 64, 256];

fn main() -> io::Result<()> {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("packaging/icons");
    fs::create_dir_all(&folder)?;
    for (name, side) in PNG {
        fs::write(folder.join(name).with_extension("png"), png(side))?;
    }
    fs::write(folder.join("conchiglia.ico"), ico())
}

fn png(side: u32) -> Vec<u8> {
    let rgba = paint(side as usize, &ROUND);
    let image = RgbaImage::from_raw(side, side, rgba).expect("four bytes for each pixel");
    let mut file = Cursor::new(Vec::new());
    image
        .write_to(&mut file, ImageFormat::Png)
        .expect("only memory is written");
    file.into_inner()
}

/// All the sizes in one file: a header, an entry for each image, and the images.
fn ico() -> Vec<u8> {
    let images = ICO.map(|side| {
        // Not every program reads small icons in PNG.
        let image = if side < 256 { bitmap(side) } else { png(side) };
        (side, image)
    });
    let mut file = Vec::new();
    for number in [0, 1, ICO.len() as u16] {
        file.extend(number.to_le_bytes());
    }
    let mut start = 6 + 16 * ICO.len();
    for (side, image) in &images {
        // A side of 256 is written as 0.
        file.extend([*side as u8, *side as u8, 0, 0, 1, 0, 32, 0]);
        file.extend((image.len() as u32).to_le_bytes());
        file.extend((start as u32).to_le_bytes());
        start += image.len();
    }
    for (_, image) in images {
        file.extend(image);
    }
    file
}

/// A Windows bitmap with transparency, from the bottom line to the top one.
fn bitmap(side: u32) -> Vec<u8> {
    let mut data = Vec::new();
    // The height counts the mask too, which follows the colors.
    for number in [40, side, side * 2, 1 | 32 << 16, 0, 0, 0, 0, 0, 0] {
        data.extend(number.to_le_bytes());
    }
    let rgba = paint(side as usize, &ROUND);
    for line in rgba.chunks(side as usize * 4).rev() {
        for pixel in line.chunks(4) {
            data.extend([pixel[2], pixel[1], pixel[0], pixel[3]]);
        }
    }
    // Nothing is masked, since the colors have their transparency.
    let mask_line = side.div_ceil(32) * 4;
    data.resize(data.len() + (mask_line * side) as usize, 0);
    data
}
