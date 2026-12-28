//! The frontends' logger: each record on its own stderr line, as
//! `LEVEL target message`.

/// Targets whose errors are routine, logged as debug: pulseaudio's
/// reactor reports the client dropped on every clean shutdown as
/// "Client disconnected"; a server that goes away mid-run still
/// reaches the player through cpal's stream error callback.
const ROUTINE: &[&str] = &["pulseaudio::client::reactor"];

#[derive(Debug)]
struct StderrLogger;

/// The level `metadata`'s record is logged at.
fn level(metadata: &log::Metadata<'_>) -> log::Level {
    if ROUTINE.contains(&metadata.target()) {
        log::Level::Debug
    } else {
        metadata.level()
    }
}

impl log::Log for StderrLogger {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        level(metadata) <= log::max_level()
    }

    fn log(&self, record: &log::Record<'_>) {
        if self.enabled(record.metadata()) {
            let level = level(record.metadata());
            eprintln!("{level} {} {}", record.target(), record.args());
        }
    }

    fn flush(&self) {}
}

/// Logs to stderr from `max` up.
pub fn init(max: log::LevelFilter) {
    log::set_max_level(max);
    if log::set_logger(&StderrLogger).is_err() {
        eprintln!("a logger is already set");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routine_errors_wait_for_debug() {
        let error = |target| {
            log::Log::enabled(
                &StderrLogger,
                &log::Metadata::builder()
                    .level(log::Level::Error)
                    .target(target)
                    .build(),
            )
        };
        // the only test in this crate that touches the global level
        log::set_max_level(log::LevelFilter::Warn);
        assert!(!error("pulseaudio::client::reactor"));
        assert!(error("moosub_gui::app"));
        log::set_max_level(log::LevelFilter::Debug);
        assert!(error("pulseaudio::client::reactor"));
    }
}
