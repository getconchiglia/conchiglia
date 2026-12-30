//! The model of Conchiglia: a glossy shell with its pearl, and what is around it.
//!
//! The light is part of the model: each corner knows how bright it is. The banner of the 3DS has
//! one picture with the colors of each material, from the darkest to the brightest, since the
//! HOME menu has no light to set.

use std::f32::consts::{PI, TAU};

pub type Point = [f32; 3];
pub type Rgb = [f32; 3];
/// Three rows, whose last number moves.
pub type Matrix = [[f32; 4]; 3];

/// Half the length of the shell, in units of the model. Each is 10 pixels of the screen.
const SIZE: f32 = 4.75;
/// Where the hinge is.
pub const HINGE: Point = [0.0, -1.7, -2.6];
/// How much the shell leans toward the viewer, and how much it opens.
pub const LEAN: f32 = 0.36;
pub const OPEN: f32 = 1.82;
/// Where the pearl rests, from the hinge, and its radius.
pub const PEARL: Point = [0.0, 0.75, 5.0];
pub const PEARL_SIZE: f32 = 2.0;
#[derive(Clone, Copy, PartialEq)]
pub enum Material {
    Outside,
    Inside,
    Pearl,
    Star,
    Bubble,
}

pub const MATERIALS: [Material; 5] = [
    Material::Outside,
    Material::Inside,
    Material::Pearl,
    Material::Star,
    Material::Bubble,
];

impl Material {
    /// Its colors, from what is in the shadow to what shines, with 16 levels for each of red,
    /// green and blue: those that the picture of the banner can have.
    pub fn colors(self) -> [Rgb; 5] {
        let colors: [u32; 5] = match self {
            Self::Outside => [0xC35, 0xF46, 0xF76, 0xFA9, 0xFFF],
            Self::Inside => [0xD67, 0xFA9, 0xFDC, 0xFEE, 0xFFF],
            Self::Pearl => [0x79D, 0xBBF, 0xDEF, 0xFFF, 0xFFF],
            Self::Star => [0xE81, 0xFB2, 0xFD4, 0xFE9, 0xFFF],
            Self::Bubble => [0x27D, 0x4AE, 0x6CF, 0xAEF, 0xFFF],
        };
        colors.map(|color| [8, 4, 0].map(|shift| ((color >> shift) & 15) as f32 * 17.0))
    }

    /// Its color where there is this much light, from 0 to 1.
    pub fn color(self, light: f32) -> Rgb {
        let colors = self.colors();
        let at = light.clamp(0.0, 1.0) * 4.0;
        let first = (at as usize).min(3);
        let mix = |i: usize| {
            let (from, to) = (colors[first][i], colors[first + 1][i]);
            from + (to - from) * (at - first as f32)
        };
        [mix(0), mix(1), mix(2)]
    }
}

#[derive(Clone, Copy)]
pub struct Corner {
    pub at: Point,
    pub normal: Point,
    /// How much of the light gets there.
    pub reach: f32,
    /// How bright it is there.
    pub light: f32,
    pub material: Material,
}

#[derive(Clone, Default)]
pub struct Mesh {
    pub corners: Vec<Corner>,
    pub triangles: Vec<[u32; 3]>,
}

/// How bright something is that faces this way.
pub fn light(normal: Point, reach: f32) -> f32 {
    const KEY: Point = [-0.44, 0.72, 0.54];
    const SHINE: Point = [-0.25, 0.41, 0.876];
    let key = ((dot(normal, KEY) + 0.35) / 1.35).max(0.0);
    let sky = 0.5 + 0.5 * normal[1];
    let edge = (1.0 - normal[2].max(0.0)).powi(3) * sky;
    let shine = dot(normal, SHINE).max(0.0).powf(30.0);
    ((0.10 + 0.50 * key + 0.16 * sky) * reach + 0.10 * edge + 0.55 * shine).min(1.0)
}

fn dot(a: Point, b: Point) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: Point, b: Point) -> Point {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn minus(a: Point, b: Point) -> Point {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

pub fn unit(a: Point) -> Point {
    let length = dot(a, a).sqrt().max(1e-9);
    a.map(|v| v / length)
}

/// From 0 to 1 while `at` goes from `from` to `to`, starting and ending slowly.
pub fn smooth(from: f32, to: f32, at: f32) -> f32 {
    let at = ((at - from) / (to - from)).clamp(0.0, 1.0);
    at * at * (3.0 - 2.0 * at)
}

impl Mesh {
    /// The same after it has been moved, with the light that it has there.
    pub fn at(&self, matrix: &Matrix) -> Self {
        let corners = self.corners.iter().map(|corner| {
            let normal = unit(turned(*matrix, corner.normal));
            Corner {
                at: moved(matrix, corner.at),
                normal,
                light: light(normal, corner.reach),
                ..*corner
            }
        });
        Self {
            corners: corners.collect(),
            triangles: self.triangles.clone(),
        }
    }

    /// Adds a surface that goes around: `shape` gives a point, and how much light gets there,
    /// from the part of the turn and the way from one end to the other. It is seen from the
    /// side where turns go to the right as the way goes down, or else it is `mirrored`.
    fn add(
        &mut self,
        material: Material,
        turns: &[f32],
        ways: &[f32],
        mirrored: bool,
        shape: impl Fn(f32, f32) -> (Point, f32),
    ) {
        let first = self.corners.len() as u32;
        let (start, end) = (ways[0], ways[ways.len() - 1]);
        for &way in ways {
            for &turn in turns {
                let (at, reach) = shape(turn, way);
                // Where all turns meet, the sides are those of the points around.
                const NEAR: f32 = 0.004;
                let near = way.clamp(start + 0.02 * (end - start), end - 0.02 * (end - start));
                let across = minus(shape(turn + NEAR, near).0, shape(turn - NEAR, near).0);
                let down = minus(
                    shape(turn, (near + NEAR).min(end)).0,
                    shape(turn, (near - NEAR).max(start)).0,
                );
                let normal = unit(cross(down, across));
                let normal = if mirrored { normal.map(|v| -v) } else { normal };
                self.corners.push(Corner {
                    at,
                    normal,
                    reach,
                    light: light(normal, reach),
                    material,
                });
            }
        }
        let width = turns.len() as u32;
        for row in 0..ways.len() as u32 - 1 {
            for column in 0..width - 1 {
                let corner = |r: u32, c: u32| first + (row + r) * width + column + c;
                let (a, b, c, d) = (corner(0, 0), corner(0, 1), corner(1, 1), corner(1, 0));
                for [a, b, c] in [[a, d, c], [a, c, b]] {
                    let at = |i: u32| self.corners[i as usize].at;
                    let sides = cross(minus(at(b), at(a)), minus(at(c), at(a)));
                    // Where all turns meet, one of the two is a line.
                    if dot(sides, sides) > 1e-10 {
                        self.triangles
                            .push(if mirrored { [a, c, b] } else { [a, b, c] });
                    }
                }
            }
        }
    }
}

/// Ribs of the shell, and how far they go from the front, in radians.
const RIBS: f32 = 7.0;
const SPREAD: f32 = 2.3;
/// How much wider than long it is, how deep, and how thick its edge is.
const WIDE: f32 = 1.14;
const DEEP: f32 = 0.42;
const EDGE: f32 = 0.105;
/// The part of the way that the edge takes.
const LIP: f32 = 0.115;

/// How high the rib is at this angle.
fn rib(angle: f32) -> f32 {
    if angle.abs() >= SPREAD {
        return 0.0;
    }
    let along = ((angle / SPREAD + 1.0) / 2.0 * RIBS).fract();
    (PI * along).sin().max(0.0).powf(0.7)
}

/// A point of the lower half, from its hinge, and how much light gets there. The way goes from
/// the top of the outside, at 0, to the edge, at 1, around it, at 2, and to the middle of the
/// inside, at 3.
fn half(turn: f32, way: f32) -> (Point, f32) {
    let angle = (turn - 0.5) * TAU;
    let rib = rib(angle);
    // The two wings beside the hinge.
    let wing = 0.17 * (-((angle.abs() - 2.62) / 0.2).powi(2)).exp();
    let radius = 1.0 + wing + 0.075 * rib;
    let edge = [
        WIDE * radius * angle.sin(),
        0.94 + radius * angle.cos() * (1.0 - 0.3 * wing),
    ];
    const TOP: [f32; 2] = [0.0, 0.2];
    let place = |way: f32| [0, 1].map(|i| TOP[i] + (edge[i] - TOP[i]) * way);
    let dome = |way: f32| {
        let high = (1.0 - way.min(1.0).powf(2.4)).powf(0.6);
        high * (0.66 + 0.34 * smooth(0.0, 0.5, way))
    };
    let ribbed = |way: f32, much: f32| 1.0 + much * (rib - 0.6) * smooth(0.05, 0.6, way);
    let ([x, z], y, reach) = if way <= 1.0 {
        let reach = 1.0 - 0.42 * (1.0 - rib) * smooth(0.05, 0.5, way);
        (
            place(way),
            -EDGE - DEEP * dome(way) * ribbed(way, 0.3),
            reach,
        )
    } else if way <= 2.0 {
        let (up, out) = ((way - 1.0) * PI / 2.0).sin_cos();
        (place(1.0 - LIP + LIP * out), -EDGE + EDGE * up, 1.0)
    } else {
        let way = 3.0 - way;
        let hinge = 1.0 - smooth(0.0, 0.75, way);
        let dark =
            1.0 - 0.26 * dome(way) - 0.26 * hinge - 0.2 * (1.0 - rib) * smooth(0.1, 0.6, way);
        let deep = 0.84 * DEEP * dome(way) * ribbed(way, 0.22);
        (place(way * (1.0 - LIP)), -deep, dark)
    };
    ([x * SIZE, y * SIZE, z * SIZE], reach)
}

/// How finely the shapes are made.
#[derive(Clone, Copy, PartialEq)]
pub enum Detail {
    /// For what moves too fast to be looked at in the banner.
    Least,
    /// For the rest of the banner.
    Low,
    High,
}

/// Numbers from 0 to 1.
fn steps(count: usize) -> Vec<f32> {
    (0..=count).map(|i| i as f32 / count as f32).collect()
}

/// One half of the shell, from its hinge.
pub fn shell(detail: Detail, is_upper: bool) -> Mesh {
    let (turns, ways) = if detail == Detail::High {
        (steps(420), steps(150).iter().map(|w| w * 3.0).collect())
    } else {
        let mut angles: Vec<f32> = Vec::new();
        for rib in 0..RIBS as usize {
            let places: &[f32] = match detail {
                Detail::Least => &[0.0, 0.5],
                _ => &[0.0, 0.25, 0.5, 0.75],
            };
            for along in places {
                angles.push(((rib as f32 + along) / RIBS * 2.0 - 1.0) * SPREAD);
            }
        }
        angles.extend([SPREAD, 2.62, PI, -PI, -2.62]);
        if detail == Detail::Low {
            angles.extend([2.44, 2.8, -2.8, -2.44]);
        }
        angles.sort_by(f32::total_cmp);
        let turns = angles.iter().map(|angle| angle / TAU + 0.5).collect();
        let ways = match detail {
            Detail::Least => vec![0.0, 0.5, 0.85, 1.0, 2.0, 2.4, 3.0],
            _ => vec![0.0, 0.3, 0.6, 0.85, 1.0, 1.5, 2.0, 2.15, 2.5, 3.0],
        };
        (turns, ways)
    };
    let mut mesh = Mesh::default();
    let shape = |turn: f32, way: f32| {
        let ([x, y, z], mut reach) = half(turn, way);
        if !is_upper && way > 2.0 {
            // The pearl is in the way.
            let away = (x - PEARL[0]).hypot(z - PEARL[2]) / PEARL_SIZE;
            reach *= 1.0 - 0.45 * (1.0 - smooth(0.5, 1.5, away));
        }
        ([x, if is_upper { -y } else { y }, z], reach)
    };
    let between = |from: f32, to: f32| -> Vec<f32> {
        let ways = ways.iter().copied();
        ways.filter(|way| (from..=to).contains(way)).collect()
    };
    for (material, from, to) in [
        (Material::Outside, 0.0, 1.0),
        (Material::Outside, 1.0, 2.0),
        (Material::Inside, 2.0, 3.0),
    ] {
        mesh.add(material, &turns, &between(from, to), !is_upper, shape);
    }
    mesh
}

pub fn ball(material: Material, radius: f32, around: usize, down: usize) -> Mesh {
    let mut mesh = Mesh::default();
    let shape = |turn: f32, way: f32| {
        let ((across, up), (x, z)) = ((way * PI).sin_cos(), (turn * TAU).sin_cos());
        ([x * across, up, z * across].map(|v| v * radius), 1.0)
    };
    mesh.add(material, &steps(around), &steps(down), false, shape);
    mesh
}

/// A star with four points, thick in the middle.
pub fn star(detail: Detail) -> Mesh {
    let (around, down) = if detail == Detail::High {
        (160, 40)
    } else {
        (8, 2)
    };
    let mut mesh = Mesh::default();
    let shape = |turn: f32, way: f32| {
        let angle = turn * TAU;
        // The sides between the points bend inward.
        const BEND: f32 = 0.62;
        let sides = angle.sin().abs().powf(BEND) + angle.cos().abs().powf(BEND);
        let radius = sides.powf(-1.0 / BEND);
        let out = (way * PI).sin();
        let (x, y) = angle.sin_cos();
        let deep = 0.34 * (way * PI).cos();
        ([-x * out * radius, y * out * radius, deep], 1.0)
    };
    mesh.add(Material::Star, &steps(around), &steps(down), true, shape);
    mesh
}

/// Where a part is from the one it hangs from: moved, turned around one axis, and scaled.
#[derive(Clone, Copy, PartialEq)]
pub struct Pose {
    pub place: Point,
    pub axis: usize,
    pub angle: f32,
    pub size: Point,
}

pub const STILL: Pose = Pose {
    place: [0.0; 3],
    axis: 1,
    angle: 0.0,
    size: [1.0; 3],
};

impl Pose {
    pub fn matrix(&self) -> Matrix {
        let mut matrix = rotation(self.axis, self.angle);
        for (row, place) in matrix.iter_mut().zip(self.place) {
            for (value, size) in row.iter_mut().zip(self.size) {
                *value *= size;
            }
            row[3] = place;
        }
        matrix
    }
}

pub fn rotation(axis: usize, angle: f32) -> Matrix {
    let (sin, cos) = angle.sin_cos();
    let mut matrix = [[0.0; 4]; 3];
    let (next, last) = ((axis + 1) % 3, (axis + 2) % 3);
    matrix[axis][axis] = 1.0;
    (matrix[next][next], matrix[next][last]) = (cos, -sin);
    (matrix[last][next], matrix[last][last]) = (sin, cos);
    matrix
}

/// Does `second` first, and then `first`.
pub fn joined(first: &Matrix, second: &Matrix) -> Matrix {
    let mut joined = [[0.0; 4]; 3];
    for (row, from) in joined.iter_mut().zip(first) {
        for (column, value) in row.iter_mut().enumerate() {
            *value = (0..3).map(|i| from[i] * second[i][column]).sum();
        }
        row[3] += from[3];
    }
    joined
}

pub fn turned(matrix: Matrix, at: Point) -> Point {
    matrix.map(|row| dot([row[0], row[1], row[2]], at))
}

pub fn moved(matrix: &Matrix, at: Point) -> Point {
    matrix.map(|row| dot([row[0], row[1], row[2]], at) + row[3])
}
