//! Draws the model like the HOME menu does: from the same place, and only the sides that face
//! the viewer.

use super::shell::{Matrix, Mesh, Rgb, light, moved, turned, unit};

/// Where the HOME menu looks from, straight ahead, and half of what it sees up and down.
pub const EYE: [f32; 3] = [0.0, 1.0, 44.786];
const VIEW: f32 = 15.0;
const SCREEN: (f32, f32) = (400.0, 240.0);

/// What is drawn of the screen.
#[derive(Clone, Copy)]
pub struct Frame {
    pub width: usize,
    pub height: usize,
    /// The pixel of the screen that goes in the middle, and how many times larger it is.
    pub middle: (f32, f32),
    pub zoom: f32,
    /// Whether the light is that of each point, or that of the corners.
    pub is_fine: bool,
}

/// The upper screen, as it is.
pub const WHOLE: Frame = Frame {
    width: 400,
    height: 240,
    middle: (200.0, 120.0),
    zoom: 1.0,
    is_fine: false,
};

/// How many times each pixel is looked at, in each direction.
const SAMPLES: usize = 4;

/// Draws over a background, whose colors go from 0 to 255.
pub fn draw(
    frame: Frame,
    things: &[(&Mesh, Matrix)],
    background: impl Fn(f32, f32) -> Rgb,
) -> Vec<u8> {
    let (width, height) = (frame.width * SAMPLES, frame.height * SAMPLES);
    let mut nearest = vec![0.0f32; width * height];
    let mut colors: Vec<Rgb> = (0..width * height)
        .map(|i| {
            let place = |at: usize, of: usize| (at as f32 + 0.5) / of as f32;
            background(place(i % width, width), place(i / width, height))
        })
        .collect();

    let far = SCREEN.1 / 2.0 / VIEW.to_radians().tan();
    let zoom = frame.zoom * SAMPLES as f32;
    for (mesh, matrix) in things {
        let corners: Vec<_> = mesh
            .corners
            .iter()
            .map(|corner| {
                let [x, y, z] = moved(matrix, corner.at);
                let near = 1.0 / (EYE[2] - z);
                let across = SCREEN.0 / 2.0 + far * (x - EYE[0]) * near;
                let down = SCREEN.1 / 2.0 - far * (y - EYE[1]) * near;
                let at = [
                    (across - frame.middle.0) * zoom + width as f32 / 2.0,
                    (down - frame.middle.1) * zoom + height as f32 / 2.0,
                ];
                (at, near, unit(turned(*matrix, corner.normal)))
            })
            .collect();
        for triangle in &mesh.triangles {
            let [a, b, c] = triangle.map(|i| corners[i as usize]);
            let side = |a: [f32; 2], b: [f32; 2], p: [f32; 2]| {
                (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0])
            };
            let area = side(a.0, b.0, c.0);
            // Down is positive here, so what faces the viewer goes the other way around.
            if area >= 0.0 {
                continue;
            }
            let range = |axis: usize, most: usize| {
                let values = [a.0[axis], b.0[axis], c.0[axis]];
                let low = values.into_iter().fold(f32::MAX, f32::min).max(0.0);
                let high = values.into_iter().fold(f32::MIN, f32::max).max(0.0);
                low as usize..(high as usize + 1).min(most)
            };
            let own = triangle.map(|i| mesh.corners[i as usize]);
            for y in range(1, height) {
                for x in range(0, width) {
                    let p = [x as f32 + 0.5, y as f32 + 0.5];
                    let parts = [side(b.0, c.0, p), side(c.0, a.0, p), side(a.0, b.0, p)]
                        .map(|part| part / area);
                    if parts.iter().any(|part| *part < 0.0) {
                        continue;
                    }
                    let mix = |values: [f32; 3]| -> f32 {
                        values.iter().zip(parts).map(|(v, part)| v * part).sum()
                    };
                    let near = mix([a.1, b.1, c.1]);
                    let place = y * width + x;
                    if near <= nearest[place] {
                        continue;
                    }
                    nearest[place] = near;
                    let bright = if frame.is_fine {
                        let normal = [0, 1, 2].map(|i| mix([a.2[i], b.2[i], c.2[i]]));
                        light(unit(normal), mix(own.map(|corner| corner.reach)))
                    } else {
                        mix(own.map(|corner| corner.light))
                    };
                    colors[place] = own[0].material.color(bright);
                }
            }
        }
    }

    let count = (SAMPLES * SAMPLES) as f32;
    (0..frame.width * frame.height)
        .flat_map(|i| {
            let (x, y) = (i % frame.width * SAMPLES, i / frame.width * SAMPLES);
            let mut sum = [0.0; 3];
            for sample in 0..SAMPLES * SAMPLES {
                let place = (y + sample / SAMPLES) * width + x + sample % SAMPLES;
                for (sum, color) in sum.iter_mut().zip(colors[place]) {
                    *sum += color;
                }
            }
            sum.map(|sum| (sum / count + 0.5) as u8)
        })
        .collect()
}
