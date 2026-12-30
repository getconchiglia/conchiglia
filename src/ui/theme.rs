//! The look: white cards with soft shadows on light paper, a blue ring around what is
//! selected, and round tools with colored signs. The launchers for the consoles have the
//! same.

use std::f32::consts::{FRAC_PI_2, TAU};
use std::sync::Arc;

use egui::epaint::{Mesh, RectShape, Shadow, Vertex};
use egui::{
    Align2, Color32, ColorImage, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Id,
    Painter, Pos2, Rect, Shape, Stroke, StrokeKind, TextureHandle, TextureId, TextureOptions,
    TextureWrapMode, Vec2, pos2, vec2,
};

use crate::nds::Console;

pub const TEXT: Color32 = Color32::from_rgb(44, 45, 50);
pub const MUTED: Color32 = Color32::from_rgb(98, 100, 110);
pub const ACCENT: Color32 = Color32::from_rgb(24, 112, 232);
pub const GOOD: Color32 = Color32::from_rgb(22, 142, 70);
pub const WARN: Color32 = Color32::from_rgb(210, 50, 38);
/// Behind what is written on a card.
pub const WELL: Color32 = Color32::from_rgb(241, 242, 246);
/// The same below the pointer.
pub const LIT: Color32 = Color32::from_rgb(226, 237, 253);
/// The lines around it.
const EDGE: Color32 = Color32::from_rgb(196, 200, 211);
/// The ring, from its top to its bottom, and what fills up while something goes on.
const RING: [Color32; 2] = [
    Color32::from_rgb(56, 176, 255),
    Color32::from_rgb(20, 112, 240),
];
const PAPER: Color32 = Color32::from_gray(239);
const FOLD: Color32 = Color32::from_gray(246);
pub const CARD_RADIUS: f32 = 22.0;
pub const TILE_RADIUS: f32 = 16.0;
/// How wide the frame of a game is.
pub const FRAME: f32 = 6.0;

pub fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("bold".into()))
}

pub fn install(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let bytes: &'static [u8] = include_bytes!("../../assets/fonts/ConsoleSans.ttf");
    let fallbacks = fonts.families[&FontFamily::Proportional].clone();
    for (family, name, weight) in [
        (FontFamily::Proportional, "console-sans", 550.0),
        (FontFamily::Name("bold".into()), "console-sans-bold", 750.0),
    ] {
        let mut data = FontData::from_static(bytes);
        data.tweak.coords = egui::epaint::text::VariationCoords::new([(b"wght", weight)]);
        // Its letters are large for their size.
        data.tweak.scale = 0.9;
        fonts.font_data.insert(name.to_owned(), Arc::new(data));
        let mut stack = vec![name.to_owned()];
        stack.extend(fallbacks.iter().cloned());
        fonts.families.insert(family, stack);
    }
    ctx.set_fonts(fonts);
    ctx.set_theme(egui::Theme::Light);
    // The frame that the system puts around the window goes with it.
    ctx.send_viewport_cmd(egui::ViewportCommand::SetTheme(egui::SystemTheme::Light));
    ctx.all_styles_mut(|style| {
        use egui::TextStyle::{Body, Button, Heading, Small};
        style.text_styles.insert(Body, FontId::proportional(14.5));
        style.text_styles.insert(Button, FontId::proportional(14.5));
        style.text_styles.insert(Small, FontId::proportional(12.0));
        style.text_styles.insert(Heading, bold(21.0));
        style.interaction.selectable_labels = false;
        style.spacing.item_spacing = vec2(8.0, 8.0);
        style.spacing.button_padding = vec2(14.0, 7.0);
        style.spacing.interact_size.y = 30.0;

        let visuals = &mut style.visuals;
        visuals.override_text_color = Some(TEXT);
        visuals.selection.bg_fill = Color32::from_rgb(168, 208, 252);
        visuals.selection.stroke = Stroke::new(1.0, ACCENT);
        visuals.extreme_bg_color = WELL;
        visuals.window_fill = Color32::WHITE;
        visuals.panel_fill = PAPER;
        visuals.window_stroke = Stroke::new(1.0, EDGE);
        visuals.window_corner_radius = CornerRadius::same(18);
        visuals.menu_corner_radius = CornerRadius::same(12);
        for (widget, fill, edge) in [
            (&mut visuals.widgets.inactive, WELL, EDGE),
            (&mut visuals.widgets.hovered, LIT, RING[0]),
            (
                &mut visuals.widgets.active,
                Color32::from_rgb(208, 227, 252),
                RING[1],
            ),
            (&mut visuals.widgets.open, LIT, RING[0]),
        ] {
            widget.corner_radius = CornerRadius::same(12);
            widget.weak_bg_fill = fill;
            widget.bg_fill = fill;
            widget.bg_stroke = Stroke::new(1.0, edge);
            // The marks in what can be ticked.
            widget.fg_stroke = Stroke::new(2.0, ACCENT);
            widget.expansion = 0.0;
        }
    });
}

/// Points around a rounded rectangle, each with its outward direction.
/// Positive distances lie outside `rect`. Always `OUTLINE_POINTS` long.
fn outline(rect: Rect, radius: f32, distance: f32) -> impl Iterator<Item = (Pos2, Vec2)> {
    (0..4).flat_map(move |corner| {
        let center = match corner {
            0 => rect.right_bottom() - Vec2::splat(radius),
            1 => rect.left_bottom() + vec2(radius, -radius),
            2 => rect.left_top() + Vec2::splat(radius),
            _ => rect.right_top() + vec2(-radius, radius),
        };
        (0..=CORNER_STEPS).map(move |step| {
            let angle = (corner as f32 + step as f32 / CORNER_STEPS as f32) * FRAC_PI_2;
            let normal = Vec2::angled(angle);
            (center + normal * (radius + distance), normal)
        })
    })
}

const CORNER_STEPS: usize = 10;
const OUTLINE_POINTS: u32 = 4 * (CORNER_STEPS as u32 + 1);

/// Joins consecutive outlines of a mesh with triangles.
fn connect_outlines(mesh: &mut Mesh, outlines: u32) {
    let n = OUTLINE_POINTS;
    for ring in 0..outlines - 1 {
        for i in 0..n {
            let (a, b) = (ring * n + i, ring * n + (i + 1) % n);
            mesh.add_triangle(a, b, a + n);
            mesh.add_triangle(b, b + n, a + n);
        }
    }
}

/// Fills the convex outline whose vertices start at `first`.
fn fill_outline(mesh: &mut Mesh, first: u32) {
    for i in 1..OUTLINE_POINTS - 1 {
        mesh.add_triangle(first, first + i, first + i + 1);
    }
}

pub fn image(painter: &Painter, rect: Rect, radius: f32, texture: TextureId, tint: Color32) {
    let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
    painter.add(RectShape::filled(rect, radius, tint).with_texture(texture, uv));
}

/// How large the pattern of the paper is before it repeats.
const PATTERN: f32 = 28.0;

/// The pattern: faint triangles.
fn triangles(painter: &Painter) -> TextureId {
    const PIXELS: usize = 112;
    let id = Id::unique("paper");
    let kept: Option<TextureHandle> = painter.ctx().data(|d| d.get_temp(id));
    let texture = kept.unwrap_or_else(|| {
        let half = PIXELS as f32 / 2.0;
        let pixels = (0..PIXELS * PIXELS).map(|at| {
            let (x, y) = ((at % PIXELS) as f32 + 0.5, (at / PIXELS) as f32 + 0.5);
            // Each row is half a triangle further than the one above.
            let shift = if y < half { 0.0 } else { half };
            let across = ((x + shift).rem_euclid(PIXELS as f32) - half).abs();
            let inside = (y.rem_euclid(half) - across + 0.5).clamp(0.0, 1.0);
            PAPER.lerp_to_gamma(FOLD, inside)
        });
        let picture = ColorImage::new([PIXELS; 2], pixels.collect());
        let options = TextureOptions {
            wrap_mode: TextureWrapMode::Repeat,
            ..TextureOptions::LINEAR
        };
        let texture = painter.ctx().load_texture("paper", picture, options);
        painter
            .ctx()
            .data_mut(|d| d.insert_temp(id, texture.clone()));
        texture
    });
    texture.id()
}

/// Paper from the top of `rect` to its bottom, as opaque there as `opacity` says.
fn sheet(painter: &Painter, rect: Rect, opacity: [f32; 2]) {
    let [above, below] = opacity.map(|o| Color32::WHITE.gamma_multiply(o));
    let mut mesh = Mesh::with_texture(triangles(painter));
    for (pos, color) in [
        (rect.left_top(), above),
        (rect.right_top(), above),
        (rect.right_bottom(), below),
        (rect.left_bottom(), below),
    ] {
        // It lies in the same place wherever it is drawn.
        let uv = (pos.to_vec2() / PATTERN).to_pos2();
        mesh.vertices.push(Vertex { pos, uv, color });
    }
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    painter.add(mesh);
}

/// The paper behind everything.
pub fn paper(painter: &Painter, rect: Rect) {
    sheet(painter, rect, [1.0, 1.0]);
}

/// Lets what scrolls below `rect` fade out at its upper or lower edge.
pub fn fade(painter: &Painter, rect: Rect, is_top: bool) {
    let opacity = if is_top { [1.0, 0.0] } else { [0.0, 1.0] };
    sheet(painter, rect, opacity);
}

fn shadow(painter: &Painter, rect: Rect, radius: f32, depth: f32) {
    let shadow = Shadow {
        offset: [0, (3.0 * depth) as i8],
        blur: (12.0 * depth) as u8,
        spread: 0,
        color: Color32::from_rgba_unmultiplied(34, 38, 62, 58),
    };
    painter.add(shadow.as_shape(rect, radius));
}

/// A white card that lies on the paper.
pub fn card(painter: &Painter, rect: Rect, radius: f32) {
    let radius = radius.min(rect.height() / 2.0).min(rect.width() / 2.0);
    shadow(painter, rect, radius, 1.3);
    painter.rect_filled(rect, radius, Color32::WHITE);
}

/// Something to choose on a card.
pub fn choice(painter: &Painter, rect: Rect, is_lit: bool, is_chosen: bool) {
    painter.rect_filled(rect, 12.0, if is_lit { LIT } else { WELL });
    if is_chosen {
        let stroke = Stroke::new(2.5, RING[1]);
        painter.rect_stroke(rect, 12.0, stroke, StrokeKind::Inside);
    }
}

/// A rounded rectangle whose color changes from its top to its bottom.
fn slab(painter: &Painter, rect: Rect, radius: f32, [top, bottom]: [Color32; 2]) {
    // The shape below has the smooth edge that a mesh does not.
    painter.rect_filled(rect, radius, top.lerp_to_gamma(bottom, 0.5));
    let mut mesh = Mesh::default();
    for (pos, _) in outline(rect, radius, -0.6) {
        let down = ((pos.y - rect.min.y) / rect.height()).clamp(0.0, 1.0);
        mesh.colored_vertex(pos, top.lerp_to_gamma(bottom, down));
    }
    fill_outline(&mut mesh, 0);
    painter.add(mesh);
}

/// The plastic around a game. What is inside of [`FRAME`] is white.
pub fn frame(painter: &Painter, rect: Rect) {
    shadow(painter, rect, TILE_RADIUS, 1.0);
    let colors = [
        Color32::from_rgb(226, 227, 231),
        Color32::from_rgb(208, 209, 215),
    ];
    slab(painter, rect, TILE_RADIUS, colors);
    let edge = Stroke::new(1.0, Color32::from_rgb(196, 198, 206));
    painter.rect_stroke(rect, TILE_RADIUS, edge, StrokeKind::Inside);
    painter.rect_filled(rect.shrink(FRAME), TILE_RADIUS - FRAME, Color32::WHITE);
}

/// The ring around what is selected, with a soft glow.
pub fn ring(painter: &Painter, rect: Rect, radius: f32, opacity: f32) {
    if opacity <= 0.0 {
        return;
    }
    // Distance outside `rect` and opacity of each loop of vertices.
    let loops = [(-0.7, 0.0), (0.0, 1.0), (2.8, 1.0), (3.5, 0.4), (10.0, 0.0)];
    let mut mesh = Mesh::default();
    for (distance, alpha) in loops {
        for (pos, _) in outline(rect, radius, distance) {
            let down = ((pos.y - rect.min.y) / rect.height()).clamp(0.0, 1.0);
            let color = RING[0].lerp_to_gamma(RING[1], down);
            mesh.colored_vertex(pos, color.gamma_multiply(alpha * opacity));
        }
    }
    connect_outlines(&mut mesh, loops.len() as u32);
    painter.add(mesh);
}

/// What is drawn on the round buttons.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sign {
    Console(Console),
    /// By title, by when they were played, and by how much.
    Order,
    Clock,
    Bars,
    Cloud,
    Disk,
    Pencil,
    Folder,
    Gear,
    /// A new version of the program.
    Update,
}

impl Sign {
    pub fn color(self) -> Color32 {
        match self {
            Self::Console(Console::Ds) => Color32::from_rgb(218, 44, 52),
            Self::Console(Console::Gba) => Color32::from_rgb(82, 74, 206),
            Self::Order | Self::Clock | Self::Bars => Color32::from_rgb(226, 120, 8),
            Self::Cloud => Color32::from_rgb(0, 146, 182),
            Self::Disk => Color32::from_rgb(26, 148, 64),
            Self::Pencil => Color32::from_rgb(160, 60, 200),
            Self::Folder => Color32::from_rgb(86, 90, 104),
            Self::Gear => Color32::from_rgb(52, 53, 60),
            Self::Update => Color32::from_rgb(214, 44, 124),
        }
    }

    /// `behind` is seen through its holes.
    pub fn paint(
        self,
        painter: &Painter,
        center: Pos2,
        size: f32,
        color: Color32,
        behind: Color32,
    ) {
        // In a drawing that is 100 wide and tall.
        let unit = size / 100.0;
        let at = |x: f32, y: f32| center + vec2(x - 50.0, y - 50.0) * unit;
        let part = |(left, top, right, bottom): (f32, f32, f32, f32), radius: f32, color| {
            let rect = Rect::from_min_max(at(left, top), at(right, bottom));
            painter.rect_filled(rect, radius * unit, color);
        };
        let polygon = |points: &[(f32, f32)]| {
            let points = points.iter().map(|(x, y)| at(*x, *y)).collect();
            painter.add(Shape::convex_polygon(points, color, Stroke::NONE));
        };
        match self {
            Self::Console(Console::Ds) => {
                part((12.0, 6.0, 88.0, 47.0), 8.0, color);
                part((12.0, 52.0, 88.0, 93.0), 8.0, color);
                part((29.0, 13.0, 71.0, 40.0), 3.0, behind);
                part((31.0, 59.0, 69.0, 86.0), 3.0, behind);
                part((16.5, 70.0, 28.5, 75.0), 1.0, behind);
                part((20.0, 66.5, 25.0, 78.5), 1.0, behind);
                part((74.0, 65.0, 81.0, 72.0), 3.5, behind);
                part((74.0, 74.0, 81.0, 81.0), 3.5, behind);
            }
            Self::Console(Console::Gba) => {
                part((9.0, 20.0, 34.0, 42.0), 7.0, color);
                part((66.0, 20.0, 91.0, 42.0), 7.0, color);
                part((3.0, 25.0, 97.0, 80.0), 19.0, color);
                part((30.0, 34.0, 70.0, 63.0), 3.0, behind);
                part((9.5, 45.0, 23.5, 49.5), 1.2, behind);
                part((14.25, 40.25, 18.75, 54.25), 1.2, behind);
                part((76.0, 47.0, 83.0, 54.0), 3.5, behind);
                part((84.0, 40.0, 91.0, 47.0), 3.5, behind);
            }
            Self::Order => {
                part((8.0, 16.0, 92.0, 30.0), 6.0, color);
                part((8.0, 43.0, 68.0, 57.0), 6.0, color);
                part((8.0, 70.0, 42.0, 84.0), 6.0, color);
            }
            Self::Clock => {
                painter.circle_filled(center, 46.0 * unit, color);
                part((46.0, 18.0, 54.0, 54.0), 4.0, behind);
                part((46.0, 46.0, 74.0, 54.0), 4.0, behind);
            }
            Self::Bars => {
                part((12.0, 52.0, 32.0, 90.0), 5.0, color);
                part((40.0, 12.0, 60.0, 90.0), 5.0, color);
                part((68.0, 34.0, 88.0, 90.0), 5.0, color);
            }
            Self::Cloud => {
                for (x, y, radius) in [(24.0, 62.0, 22.0), (50.0, 44.0, 26.0), (77.0, 63.0, 21.0)] {
                    painter.circle_filled(at(x, y), radius * unit, color);
                }
                part((24.0, 50.0, 77.0, 84.0), 0.0, color);
            }
            Self::Disk => {
                part((8.0, 8.0, 92.0, 92.0), 12.0, color);
                part((29.0, 8.0, 71.0, 37.0), 2.0, behind);
                part((54.0, 8.0, 63.0, 30.0), 0.0, color);
                part((24.0, 53.0, 76.0, 85.0), 3.0, behind);
            }
            Self::Pencil => {
                polygon(&[(60.0, 22.0), (78.0, 40.0), (36.0, 82.0), (18.0, 64.0)]);
                polygon(&[(14.0, 69.0), (31.0, 86.0), (8.0, 92.0)]);
                polygon(&[(66.0, 16.0), (75.0, 8.0), (92.0, 25.0), (84.0, 34.0)]);
            }
            Self::Folder => {
                part((8.0, 16.0, 48.0, 50.0), 8.0, color);
                part((8.0, 28.0, 92.0, 84.0), 9.0, color);
                part((8.0, 36.0, 92.0, 41.0), 0.0, behind);
            }
            Self::Update => {
                part((40.0, 8.0, 60.0, 46.0), 4.0, color);
                polygon(&[(18.0, 38.0), (82.0, 38.0), (50.0, 72.0)]);
                part((12.0, 80.0, 88.0, 92.0), 5.0, color);
            }
            Self::Gear => {
                painter.circle_filled(center, 36.0 * unit, color);
                for tooth in 0..8 {
                    let angle = tooth as f32 * TAU / 8.0;
                    let (out, side) = (Vec2::angled(angle), Vec2::angled(angle + FRAC_PI_2));
                    let corner =
                        |away: f32, aside: f32| center + (out * away + side * aside) * unit;
                    let points = vec![
                        corner(30.0, -12.0),
                        corner(49.0, -8.0),
                        corner(49.0, 8.0),
                        corner(30.0, 12.0),
                    ];
                    painter.add(Shape::convex_polygon(points, color, Stroke::NONE));
                }
                painter.circle_filled(center, 16.0 * unit, behind);
            }
        }
    }
}

/// How a round button looks at the moment. The numbers go from 0 to 1.
#[derive(Clone, Copy)]
pub struct Look {
    /// Filled with its color.
    pub shown: f32,
    pub hover: f32,
    pub press: f32,
    pub enabled: bool,
}

/// A round button. `size` is its width.
pub fn tool(painter: &Painter, center: Pos2, size: f32, sign: Sign, color: Color32, look: Look) {
    let mut painter = painter.clone();
    if !look.enabled {
        painter.multiply_opacity(0.4);
    }
    let rect = Rect::from_center_size(
        center,
        Vec2::splat(size + 3.0 * look.hover - 5.0 * look.press),
    );
    let radius = rect.width() / 2.0;
    shadow(&painter, rect, radius, 0.8);
    let fill = Color32::WHITE.lerp_to_gamma(LIT, look.press);
    let fill = fill.lerp_to_gamma(color, look.shown);
    painter.circle_filled(center, radius, fill);
    let ink = color.lerp_to_gamma(Color32::WHITE, look.shown);
    let is_wide = matches!(sign, Sign::Console(_));
    let share = if is_wide { 0.58 } else { 0.5 };
    sign.paint(&painter, center, rect.width() * share, ink, fill);
}

/// A dark label that says what something is, below it. `key` does the same.
pub fn bubble(painter: &Painter, screen: Rect, at: Pos2, text: &str, key: Option<&str>) {
    let ink = Color32::WHITE;
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), bold(13.0), ink);
    job.wrap = egui::text::TextWrapping::truncate_at_width(360.0);
    let text = painter.layout_job(job);
    let key = key.map(|key| painter.layout_no_wrap(key.to_owned(), bold(11.5), TEXT));
    let cap = key.as_ref().map_or(0.0, |k| k.size().x + 12.0);
    let gap = if key.is_some() { 8.0 } else { 0.0 };
    let size = vec2(text.size().x + cap + gap + 24.0, 28.0);
    let mut rect = Rect::from_center_size(at + vec2(0.0, size.y / 2.0), size);
    let room = screen.shrink(8.0);
    rect = rect.translate(vec2(
        (room.min.x - rect.min.x).max(0.0) + (room.max.x - rect.max.x).min(0.0),
        0.0,
    ));
    shadow(painter, rect, 14.0, 0.8);
    painter.rect_filled(rect, 14.0, TEXT);
    let mut x = rect.min.x + 12.0;
    if let Some(key) = key {
        let area = Rect::from_min_size(pos2(x, rect.center().y - 9.0), vec2(cap, 18.0));
        painter.rect_filled(area, 7.0, Color32::WHITE);
        painter.galley(area.center() - key.size() / 2.0, key, TEXT);
        x += cap + gap;
    }
    painter.galley(pos2(x, rect.center().y - text.size().y / 2.0), text, ink);
}

pub fn window_icon() -> egui::IconData {
    let file = include_bytes!("../../packaging/icons/128x128.png");
    let picture = image::load_from_memory(file).expect("the program has its icon");
    egui::IconData {
        width: picture.width(),
        height: picture.height(),
        rgba: picture.into_rgba8().into_raw(),
    }
}

/// Two colors for each cartridge, light and deep.
const PLASTIC: [[Color32; 2]; 6] = [
    [
        Color32::from_rgb(255, 176, 128),
        Color32::from_rgb(226, 96, 104),
    ],
    [
        Color32::from_rgb(104, 206, 196),
        Color32::from_rgb(36, 128, 146),
    ],
    [
        Color32::from_rgb(176, 160, 255),
        Color32::from_rgb(108, 88, 200),
    ],
    [
        Color32::from_rgb(132, 196, 255),
        Color32::from_rgb(58, 112, 204),
    ],
    [
        Color32::from_rgb(164, 220, 132),
        Color32::from_rgb(66, 146, 92),
    ],
    [
        Color32::from_rgb(255, 214, 122),
        Color32::from_rgb(208, 136, 56),
    ],
];

/// Up to two characters that stand for a title. What is in brackets, such as the region,
/// does not count.
fn initials(title: &str) -> String {
    let title = title.split(['(', '[']).next().unwrap_or_default();
    let words = title.split(|c: char| !c.is_alphanumeric() && !matches!(c, '\'' | '’'));
    let first = words.filter_map(|word| word.chars().find(|c| c.is_alphanumeric()));
    first.take(2).flat_map(char::to_uppercase).collect()
}

/// What stands for a GBA game without a cover: a white cartridge with its initials. The
/// color behind it is always the same for a game. `center` is that of the cartridge.
pub fn cartridge(painter: &Painter, rect: Rect, radius: f32, center: Pos2, title: &str) {
    let sum = title.bytes().fold(0_u32, |sum, b| {
        sum.wrapping_mul(31).wrapping_add(u32::from(b))
    });
    let colors = PLASTIC[sum as usize % PLASTIC.len()];
    slab(painter, rect, radius, colors);
    let width = rect.height() * 0.62;
    let part = |left: f32, top: f32, right: f32, bottom: f32| {
        let at = |x: f32, y: f32| center + vec2(x - 0.5, y - 0.33) * width;
        let area = Rect::from_min_max(at(left, top), at(right, bottom));
        painter.rect_filled(area, 0.05 * width, Color32::WHITE);
    };
    // The wider part on top, where it is held, then the one that goes in.
    part(0.0, 0.0, 1.0, 0.5);
    part(0.06, 0.2, 0.94, 0.66);
    let font = bold(width * 0.34);
    painter.text(
        center,
        Align2::CENTER_CENTER,
        initials(title),
        font,
        colors[1],
    );
}

/// A game card that fills with color from the bottom, `fill` from 0 to 1.
pub fn game_card(painter: &Painter, center: Pos2, height: f32, fill: f32) {
    let unit = height / 40.0;
    let rect = Rect::from_center_size(center, vec2(36.0, 40.0) * unit);
    let radius = 6.0 * unit;
    painter.rect_filled(rect, radius, Color32::from_rgb(190, 193, 203));
    let level = rect.max.y - rect.height() * fill.clamp(0.0, 1.0);
    let filled = Rect::from_min_max(pos2(rect.min.x, level), rect.max);
    slab(
        &painter.with_clip_rect(filled.intersect(painter.clip_rect())),
        rect,
        radius,
        RING,
    );
    let label = Rect::from_min_size(rect.min + vec2(7.0, 7.0) * unit, vec2(22.0, 16.0) * unit);
    painter.rect_filled(label, 2.5 * unit, Color32::from_white_alpha(235));
    for i in 0..5 {
        let min = pos2(
            rect.min.x + (7.5 + i as f32 * 4.5) * unit,
            rect.max.y - 9.5 * unit,
        );
        let contact = Rect::from_min_size(min, vec2(3.0, 5.5) * unit);
        painter.rect_filled(contact, unit, Color32::from_rgb(255, 214, 120));
    }
}

/// Rounded progress bar in the colors of the ring.
pub fn progress_bar(painter: &Painter, rect: Rect, fraction: f32) {
    let radius = rect.height() / 2.0;
    painter.rect_filled(rect, radius, Color32::from_rgb(214, 217, 225));
    let end = rect.min.x + (rect.width() * fraction.clamp(0.0, 1.0)).max(rect.height());
    painter.rect_filled(rect.with_max_x(end), radius, RING[1]);
    let light = rect.with_max_x(end).shrink(radius * 0.5);
    let light = light.with_max_y(rect.center().y);
    painter.rect_filled(light, light.height() / 2.0, RING[0].gamma_multiply(0.75));
}

/// The corners that a code has to be between.
pub fn sights(painter: &Painter, rect: Rect, color: Color32) {
    let stroke = Stroke::new(4.0, color);
    let arm = rect.width().min(rect.height()) * 0.2;
    for (corner, x, y) in [
        (rect.left_top(), 1.0, 1.0),
        (rect.right_top(), -1.0, 1.0),
        (rect.right_bottom(), -1.0, -1.0),
        (rect.left_bottom(), 1.0, -1.0),
    ] {
        let points = vec![
            corner + vec2(0.0, y * arm),
            corner,
            corner + vec2(x * arm, 0.0),
        ];
        painter.add(Shape::line(points, stroke));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn has_an_icon_for_the_window() {
        let icon = window_icon();
        assert_eq!((icon.width, icon.height), (128, 128));
        assert_eq!((icon.rgba.len(), icon.rgba[3]), (128 * 128 * 4, 0));
    }

    #[test]
    fn shortens_titles() {
        assert_eq!(initials("Metroid Fusion (USA)"), "MF");
        assert_eq!(initials("The Legend of Zelda - The Minish Cap"), "TL");
        assert_eq!(initials("Tetris"), "T");
        assert_eq!(initials("(USA)"), "");
    }
}
