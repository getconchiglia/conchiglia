//! Console output. Warnings are always printed; `--debug` adds everything the
//! app does behind the scenes.

use std::io::Write;
use std::time::Instant;

use log::{Level, LevelFilter, Log, Metadata, Record};

struct Console {
    started: Instant,
    debug: bool,
}

impl Log for Console {
    fn enabled(&self, metadata: &Metadata) -> bool {
        let ours = metadata.target().split("::").next() == Some("conchiglia");
        match (ours, self.debug) {
            (true, true) => metadata.level() <= Level::Debug,
            // Libraries can be chatty, so only their problems are of interest.
            (true, false) | (false, true) => metadata.level() <= Level::Warn,
            (false, false) => false,
        }
    }

    fn log(&self, record: &Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let area = record.target().trim_start_matches("conchiglia::");
        // A closed terminal must not bring the app down, so errors are ignored.
        let _ = writeln!(
            std::io::stderr().lock(),
            "[{:9.3}s] {:5} {area}: {}",
            self.started.elapsed().as_secs_f64(),
            record.level(),
            record.args()
        );
    }

    fn flush(&self) {}
}

pub fn init(debug: bool) {
    let console = Console {
        started: Instant::now(),
        debug,
    };
    if log::set_boxed_logger(Box::new(console)).is_ok() {
        log::set_max_level(if debug {
            LevelFilter::Debug
        } else {
            LevelFilter::Warn
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_by_origin_and_level() {
        let shows = |debug, target, level| {
            let started = Instant::now();
            let metadata = Metadata::builder().target(target).level(level).build();
            Console { started, debug }.enabled(&metadata)
        };
        assert!(shows(true, "conchiglia::covers", Level::Debug));
        assert!(!shows(false, "conchiglia::covers", Level::Info));
        assert!(shows(false, "conchiglia", Level::Warn));
        assert!(!shows(true, "winit::window", Level::Debug));
        assert!(!shows(true, "conchiglia_other", Level::Debug));
    }
}
