//! What the user sees while a folder is being scanned, and while games are recognized.

use std::time::Duration;

use egui::{Align2, Color32, FontId, Id, Painter, Rect, Ui, pos2, vec2};

use super::theme::{self, GOOD, MUTED, TEXT, WARN};
use super::{App, plural};
use crate::recognition::{Reading, time_left};
use crate::scan::Progress;

/// Quick scans finish without showing any status, to avoid a flicker.
pub const SHOW_AFTER: Duration = Duration::from_millis(250);
/// How long the final numbers stay visible.
const LINGER: Duration = Duration::from_millis(1600);
const HEIGHT: f32 = 78.0;

/// What the status strip says.
#[derive(Clone, Default)]
pub struct Strip {
    title: String,
    /// The same for narrow windows.
    short_title: String,
    count: String,
    fraction: f32,
    /// Numbers beside the bar, and what they are.
    stats: Vec<(usize, String, Color32)>,
}

impl Strip {
    fn scan(progress: Progress, done: bool) -> Self {
        let (title, short_title) = if done {
            ("Library ready", "Library ready")
        } else if progress.cloud {
            (
                "Downloading from iCloud, only this first time",
                "From iCloud",
            )
        } else {
            ("Reading your games", "Reading your games")
        };
        let mut stats = vec![
            (progress.loaded, plural(progress.loaded, "game"), TEXT),
            (progress.saves, plural(progress.saves, "save"), GOOD),
        ];
        if progress.flagged > 0 {
            stats.push((progress.flagged, "to check".into(), WARN));
        }
        stats.push((progress.folders, plural(progress.folders, "folder"), MUTED));
        let read = progress.found - progress.remaining();
        Self {
            title: title.into(),
            short_title: short_title.into(),
            count: format!("{read} of {}", progress.found),
            fraction: if done { 1.0 } else { progress.fraction() },
            stats,
        }
    }

    fn recognition(reading: &Reading) -> Self {
        Self {
            title: "Recognizing GBA games to find their saves, only this first time".into(),
            short_title: "Recognizing GBA games".into(),
            count: format!(
                "{} of {}, {}",
                reading.game,
                reading.games,
                time_left(reading)
            ),
            fraction: reading.fraction(),
            stats: Vec::new(),
        }
    }
}

impl App {
    /// Draws the status strip at the top of the library, if there is anything
    /// to report, and returns the space left for the games.
    pub(super) fn draw_scan_status(&mut self, ui: &Ui, rect: Rect) -> Rect {
        let summary = self.scan_summary.filter(|(_, at)| at.elapsed() < LINGER);
        let (progress, done) = match (&self.scan, summary) {
            // With an empty grid, the large card in the middle says it all.
            (Some(scan), _) if scan.started.elapsed() >= SHOW_AFTER && !self.order.is_empty() => {
                (Some(scan.progress), false)
            }
            (None, Some((progress, _))) => (Some(progress), true),
            _ => (None, false),
        };
        let strip = progress.map(|progress| Strip::scan(progress, done));
        let strip = strip.or_else(|| self.reading().as_ref().map(Strip::recognition));
        let is_shown = strip.is_some();
        let slide = ui
            .ctx()
            .animate_bool_with_time(Id::unique("scan-status"), is_shown, 0.22);
        // While sliding away, it keeps showing the last numbers.
        if let Some(strip) = strip {
            self.strip = strip;
        }
        if self.scan.is_some() {
            // Keeps the animations smooth even when a slow disk has no news.
            ui.ctx().request_repaint_after(Duration::from_millis(33));
        }
        if let Some((_, at)) = summary {
            let left = LINGER.saturating_sub(at.elapsed());
            ui.ctx().request_repaint_after(left);
        }
        if slide <= 0.0 {
            return rect;
        }

        let height = HEIGHT * slide;
        let area = Rect::from_min_size(rect.min, vec2(rect.width(), height));
        let mut painter = ui.painter().with_clip_rect(area.intersect(ui.clip_rect()));
        painter.multiply_opacity(slide);
        let full = Rect::from_min_size(
            pos2(rect.min.x, area.max.y - HEIGHT),
            vec2(rect.width(), HEIGHT),
        )
        .shrink2(vec2(6.0, 6.0));
        theme::card(&painter, full, 18.0);
        draw_strip(ui, &painter, full.shrink2(vec2(16.0, 0.0)), &self.strip);
        Rect::from_min_max(pos2(rect.min.x, area.max.y), rect.max)
    }

    /// Shown until the first game turns up.
    pub(super) fn draw_searching(&self, ui: &Ui, rect: Rect) {
        let Some(scan) = &self.scan else {
            return;
        };
        if scan.started.elapsed() < SHOW_AFTER {
            return;
        }
        let painter = ui.painter();
        let time = ui.input(|i| i.time) as f32;
        let center = rect.center() - vec2(0.0, 34.0 + 5.0 * (time * 2.6).sin());
        let fill = 0.5 - 0.5 * (time * 1.7).cos();
        theme::game_card(painter, center, 84.0, fill);
        let progress = scan.progress;
        painter.text(
            rect.center() + vec2(0.0, 44.0),
            Align2::CENTER_CENTER,
            "Looking for games",
            theme::bold(21.0),
            TEXT,
        );
        let folders = plural(progress.folders, "folder");
        painter.text(
            rect.center() + vec2(0.0, 70.0),
            Align2::CENTER_CENTER,
            format!("{} {folders} searched", progress.folders),
            FontId::proportional(14.5),
            MUTED,
        );
    }
}

fn draw_strip(ui: &Ui, painter: &Painter, rect: Rect, strip: &Strip) {
    // Smoothed, because results arrive in bursts.
    let id = Id::unique("scan-fraction");
    let fraction = ui.ctx().animate_value_with_time(id, strip.fraction, 0.15);
    let middle = rect.center().y;
    theme::game_card(painter, pos2(rect.min.x + 20.0, middle), 42.0, fraction);

    const COLUMN: f32 = 68.0;
    // The last one matters least.
    let is_narrow = rect.width() <= 620.0;
    let count = strip.stats.len() - usize::from(is_narrow && !strip.stats.is_empty());
    let mut x = rect.max.x - COLUMN * count as f32;
    let bar_end = x - 14.0;
    for (number, label, color) in &strip.stats[..count] {
        let center = x + COLUMN / 2.0;
        painter.text(
            pos2(center, middle - 8.0),
            Align2::CENTER_CENTER,
            number,
            theme::bold(20.0),
            *color,
        );
        painter.text(
            pos2(center, middle + 13.0),
            Align2::CENTER_CENTER,
            label,
            FontId::proportional(12.0),
            MUTED,
        );
        x += COLUMN;
    }

    let left = rect.min.x + 54.0;
    let bar = Rect::from_min_max(pos2(left, middle + 7.0), pos2(bar_end, middle + 15.0));
    let font = FontId::proportional(13.0);
    let count = painter.layout_no_wrap(strip.count.clone(), font, MUTED);
    let title = |text: &str| painter.layout_no_wrap(text.to_owned(), theme::bold(15.0), TEXT);
    // As much of it as there is room for.
    let room = bar.width() - 24.0;
    let mut text = title(&strip.title);
    if text.size().x + count.size().x > room {
        text = title(&strip.short_title);
    }
    let has_count = text.size().x + count.size().x <= room;
    let center = middle - 11.0;
    let top = |height: f32| center - height / 2.0;
    painter.galley(pos2(left, top(text.size().y)), text, TEXT);
    if has_count {
        let place = pos2(bar_end - count.size().x, top(count.size().y));
        painter.galley(place, count, MUTED);
    }
    theme::progress_bar(painter, bar, fraction);
}

/// An empty frame with a pulse that travels across the grid.
pub fn placeholder(painter: &Painter, rect: Rect, position: usize, time: f64) {
    let wave = (time as f32 * 3.0 - position as f32 * 0.35).sin() * 0.5 + 0.5;
    let mut faint = painter.clone();
    faint.multiply_opacity(0.35 + 0.3 * wave);
    theme::frame(&faint, rect);
    theme::game_card(&faint, rect.center(), rect.height() * 0.42, 0.0);
}
