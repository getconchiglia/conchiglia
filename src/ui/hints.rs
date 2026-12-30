//! What the keys do, or the buttons of a controller. The keys can be clicked.

use egui::{Align2, Color32, FontId, Painter, Pos2, Rect, Stroke, StrokeKind, pos2, vec2};

use super::menu::Command;
use super::theme::{self, LIT, TEXT};
use crate::gamepad::{Pad, Style};

pub enum Cap {
    Key(&'static str),
    Pad(Pad),
}

pub struct Hint {
    pub cap: Cap,
    pub text: &'static str,
    /// What a click on it does.
    pub command: Option<Command>,
}

const SYMBOL: f32 = 21.0;
const GAP: f32 = 7.0;
const PADDING: f32 = 10.0;

fn font() -> FontId {
    theme::bold(14.0)
}

fn cap_width(painter: &Painter, cap: &Cap, style: Style) -> f32 {
    match cap {
        Cap::Key(key) => {
            let galley = painter.layout_no_wrap((*key).to_owned(), theme::bold(11.5), TEXT);
            galley.size().x + 16.0
        }
        Cap::Pad(pad) if symbol(*pad, style).is_some() => SYMBOL,
        Cap::Pad(_) => 32.0,
    }
}

/// Where hints go beside each other, in the middle of `area`. Those that do not fit are
/// left out.
pub fn places(painter: &Painter, area: Rect, hints: &[Hint], style: Style) -> Vec<Rect> {
    const APART: f32 = 12.0;
    const HEIGHT: f32 = 30.0;
    let width = |hint: &Hint| {
        let text = painter.layout_no_wrap(hint.text.to_owned(), font(), TEXT);
        cap_width(painter, &hint.cap, style) + GAP + text.size().x + 2.0 * PADDING
    };
    let mut widths: Vec<f32> = hints.iter().map(width).collect();
    let total = |widths: &[f32]| widths.iter().sum::<f32>() + APART * widths.len() as f32 - APART;
    while total(&widths) > area.width() && widths.pop().is_some() {}
    let mut x = area.center().x - total(&widths) / 2.0;
    let place = |width: f32| {
        let min = pos2(x, area.center().y - HEIGHT / 2.0);
        x += width + APART;
        Rect::from_min_size(min, vec2(width, HEIGHT))
    };
    widths.into_iter().map(place).collect()
}

/// Draws one where [`places`] says. `lit` goes from 0 to 1 when the pointer is on it.
pub fn draw(painter: &Painter, place: Rect, hint: &Hint, style: Style, lit: f32) {
    painter.rect_filled(place, place.height() / 2.0, LIT.gamma_multiply(lit));
    let width = cap_width(painter, &hint.cap, style);
    let middle = place.center().y;
    let center = pos2(place.min.x + PADDING + width / 2.0, middle);
    match hint.cap {
        Cap::Key(key) => {
            let cap = Rect::from_center_size(center, vec2(width, 19.0));
            painter.rect_filled(cap, 9.5, TEXT);
            let font = theme::bold(11.5);
            painter.text(center, Align2::CENTER_CENTER, key, font, Color32::WHITE);
        }
        Cap::Pad(pad) => button(painter, center, pad, style),
    }
    let text = painter.layout_no_wrap(hint.text.to_owned(), font(), TEXT);
    let x = place.min.x + PADDING + width + GAP;
    painter.galley(pos2(x, middle - text.size().y / 2.0), text, TEXT);
}

/// The symbol that Console Sans has for a button on that kind of controller. `None` if
/// it has none like it.
fn symbol(pad: Pad, style: Style) -> Option<(char, Color32)> {
    let green = Color32::from_rgb(30, 140, 60);
    let red = Color32::from_rgb(208, 48, 48);
    let blue = Color32::from_rgb(32, 100, 210);
    let yellow = Color32::from_rgb(190, 130, 0);
    let pink = Color32::from_rgb(190, 70, 150);
    Some(match (style, pad) {
        (Style::Xbox, Pad::South) => ('\u{E0A0}', green),
        (Style::Xbox, Pad::East) => ('\u{E0A1}', red),
        (Style::Xbox, Pad::West) => ('\u{E0A2}', blue),
        (Style::Xbox, Pad::North) => ('\u{E0A3}', yellow),
        (Style::Nintendo, Pad::East) => ('\u{E0A0}', TEXT),
        (Style::Nintendo, Pad::South) => ('\u{E0A1}', TEXT),
        (Style::Nintendo, Pad::North) => ('\u{E0A2}', TEXT),
        (Style::Nintendo, Pad::West) => ('\u{E0A3}', TEXT),
        (Style::PlayStation, Pad::East) => ('\u{E0A4}', red),
        (Style::PlayStation, Pad::South) => ('\u{E0A5}', blue),
        (Style::PlayStation, Pad::North) => ('\u{E0A6}', green),
        (Style::PlayStation, Pad::West) => ('\u{E0A7}', pink),
        (Style::Nintendo, Pad::Start) => ('\u{E0AA}', TEXT),
        (Style::Nintendo, Pad::Select) => ('\u{E0AB}', TEXT),
        (_, Pad::Start | Pad::Select) => return None,
        (Style::Nintendo, Pad::L1) => ('\u{E0C0}', TEXT),
        (Style::Nintendo, Pad::R1) => ('\u{E0C1}', TEXT),
        (Style::PlayStation, Pad::L1) => ('\u{E0C2}', TEXT),
        (Style::PlayStation, Pad::R1) => ('\u{E0C3}', TEXT),
        (Style::Nintendo, Pad::L2) => ('\u{E0C4}', TEXT),
        (Style::PlayStation, Pad::L2) => ('\u{E0C5}', TEXT),
        (Style::Nintendo, Pad::R2) => ('\u{E0C6}', TEXT),
        (Style::PlayStation, Pad::R2) => ('\u{E0C7}', TEXT),
        (Style::Xbox, Pad::L1) => ('\u{E0C8}', TEXT),
        (Style::Xbox, Pad::R1) => ('\u{E0C9}', TEXT),
        (Style::Xbox, Pad::L2) => ('\u{E0CA}', TEXT),
        (Style::Xbox, Pad::R2) => ('\u{E0CB}', TEXT),
        _ => ('\u{E0B8}', TEXT),
    })
}

/// One controller button, with the symbol it has on that kind of controller.
fn button(painter: &Painter, center: Pos2, pad: Pad, style: Style) {
    if let Some((symbol, color)) = symbol(pad, style) {
        let font = theme::bold(SYMBOL * 1.15);
        painter.text(center, Align2::CENTER_CENTER, symbol, font, color);
        return;
    }
    // Menu and View on Xbox, Options and Create on PlayStation.
    let light = Color32::WHITE;
    let cap = Rect::from_center_size(center, vec2(30.0, 18.0));
    painter.rect_filled(cap, 6.0, TEXT);
    if pad == Pad::Start {
        for dy in [-3.5, 0.0, 3.5] {
            let line = [center + vec2(-5.0, dy), center + vec2(5.0, dy)];
            painter.line_segment(line, Stroke::new(1.6, light));
        }
    } else {
        for offset in [vec2(-2.0, -1.5), vec2(2.0, 1.5)] {
            let window = Rect::from_center_size(center + offset, vec2(8.0, 6.5));
            painter.rect_stroke(window, 1.0, Stroke::new(1.4, light), StrokeKind::Middle);
        }
    }
}
