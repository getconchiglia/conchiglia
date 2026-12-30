//! The icon of Conchiglia: the open shell with its pearl, among stars, on the blue of the Home
//! interface. It is drawn from the model of the banner of the 3DS, so that it has
//! the right pixels at any size. The programs do not draw it: they have the pictures.

pub mod render;
pub mod shell;

use render::{Frame, draw};
use shell::{
    Detail, HINGE, LEAN, Material, OPEN, PEARL, PEARL_SIZE, Pose, Rgb, STILL, ball, joined, shell,
    star,
};

/// What is around the shell. Lengths are in sides of the icon.
pub struct Look {
    /// The light of the water, what is around it, and the corners.
    pub water: [Rgb; 3],
    /// What is below the shell.
    pub shadow: Rgb,
    /// How much is left empty on each side, and how round the corners are.
    pub margin: f32,
    pub radius: f32,
    /// Where each star is in the space of the model, its size and how much it is turned.
    pub stars: [[f32; 4]; 2],
}

/// The whole square, for the consoles that round the corners on their own.
pub const SQUARE: Look = Look {
    water: [
        [142.0, 230.0, 252.0],
        [64.0, 186.0, 245.0],
        [28.0, 132.0, 226.0],
    ],
    shadow: [17.0, 82.0, 163.0],
    margin: 0.0,
    radius: 0.0,
    stars: [[5.85, 6.1, 1.5, 0.2], [-6.3, -1.0, 1.05, -0.15]],
};

/// With round corners and nothing around them, for computers and for the web.
pub const ROUND: Look = Look {
    margin: 0.0625,
    radius: 0.21,
    stars: [[5.35, 5.6, 1.5, 0.2], [-6.0, -1.0, 1.05, -0.15]],
    ..SQUARE
};

/// The one of Conchiglia GBA, in the color of that console.
pub const VIOLET: Look = Look {
    water: [
        [150.0, 130.0, 246.0],
        [134.0, 112.0, 238.0],
        [104.0, 80.0, 216.0],
    ],
    shadow: [54.0, 36.0, 140.0],
    ..SMALL
};

/// For the 32 pixels of a DS icon, where the menu shows what is around it.
pub const SMALL: Look = Look {
    margin: 0.0,
    radius: 0.2,
    stars: [[5.2, 5.4, 1.7, 0.0], [-6.0, -0.8, 1.2, 0.0]],
    ..SQUARE
};

/// How much the shell is turned to its side.
const TURN: f32 = 0.1816;

impl Look {
    fn water(&self, x: f32, y: f32) -> Rgb {
        /// How far the first color goes.
        const NEAR: f32 = 0.42;
        let [light, around, corners] = self.water;
        let away = (x - 0.42).hypot(y - 0.28);
        let color = if away < NEAR {
            mix(light, around, away / NEAR)
        } else {
            mix(around, corners, (away - NEAR) / 0.5)
        };
        let shadow = 1.0 - ((x - 0.51) / 0.40).hypot((y - 0.885) / 0.075);
        mix(color, self.shadow, 0.55 * shadow.max(0.0).sqrt())
    }

    /// Whether a point of the icon has a color, with both numbers from 0 to 1.
    fn has(&self, x: f32, y: f32) -> bool {
        let beyond = |at: f32| (at - 0.5).abs() - (0.5 - self.margin - self.radius);
        let (dx, dy) = (beyond(x), beyond(y));
        dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) <= self.radius
    }
}

fn mix(from: Rgb, to: Rgb, part: f32) -> Rgb {
    [0, 1, 2].map(|i| from[i] + (to[i] - from[i]) * part.clamp(0.0, 1.0))
}

/// Paints `side` × `side` pixels of RGBA with smooth edges.
pub fn paint(side: usize, look: &Look) -> Vec<u8> {
    let still = |place, axis, angle, size| {
        let pose = Pose {
            place,
            axis,
            angle,
            size: [size; 3],
        };
        pose.matrix()
    };
    let leaning = still(HINGE, 0, LEAN, 1.0);
    let body = joined(&still(STILL.place, 1, TURN, 1.0), &leaning);
    let part = |place, axis, angle| joined(&body, &still(place, axis, angle, 1.0));
    let twinkle = star(Detail::High);
    let stars = look
        .stars
        .map(|[x, y, size, angle]| (&twinkle, still([x, y, 3.0], 2, angle, size)));
    let (lower, upper) = (shell(Detail::High, false), shell(Detail::High, true));
    let pearl = ball(Material::Pearl, PEARL_SIZE, 160, 80);
    let things = [
        (&lower, body),
        // Open a little more than it stays in the banner.
        (&upper, part(STILL.place, 0, -1.0246 * OPEN)),
        (&pearl, part(PEARL, 0, 0.0)),
        stars[0],
        stars[1],
    ];
    // The margin is around the whole picture.
    let inside = 1.0 - 2.0 * look.margin;
    let frame = Frame {
        width: side,
        height: side,
        middle: (200.5, 125.0),
        zoom: side as f32 * inside / 158.0,
        is_fine: true,
    };
    let within = |at: f32| (at - look.margin) / inside;
    let colors = draw(frame, &things, |x, y| look.water(within(x), within(y)));
    let pixels = colors.as_chunks::<3>().0.iter().enumerate();
    pixels
        .flat_map(|(i, &[red, green, blue])| {
            [red, green, blue, coverage(look, side, i % side, i / side)]
        })
        .collect()
}

/// How much of a pixel has a color.
fn coverage(look: &Look, side: usize, x: usize, y: usize) -> u8 {
    const SAMPLES: usize = 8;
    let at = |pixel: usize, sample: usize| {
        (pixel as f32 + (sample as f32 + 0.5) / SAMPLES as f32) / side as f32
    };
    let hits = (0..SAMPLES * SAMPLES)
        .filter(|sample| look.has(at(x, sample % SAMPLES), at(y, sample / SAMPLES)))
        .count();
    (hits * 255 / (SAMPLES * SAMPLES)) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn has_a_shell_with_a_pearl_on_water() {
        for (look, corner) in [(SQUARE, 255), (ROUND, 0), (SMALL, 0)] {
            let rgba = paint(64, &look);
            let at = |x: usize, y: usize| -> [u8; 4] {
                std::array::from_fn(|i| rgba[(y * 64 + x) * 4 + i])
            };
            assert_eq!(at(0, 0)[3], corner);
            // The pearl is almost white, the shell above it is red, and the edge is blue.
            let [red, green, blue, alpha] = at(33, 44);
            assert!(red.min(green).min(blue) > 200 && alpha == 255);
            let [red, _, blue, _] = at(32, 16);
            assert!(red > blue);
            let [red, _, blue, alpha] = at(6, 14);
            assert!(blue > red && alpha == 255);
        }
    }
}
