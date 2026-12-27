//! The installed font families, for the font field's picker and its
//! cycling (Python's `_installed_font_families`: sorted, found once).
//! Qt asked its font database; here fontconfig's `fc-list` answers (the
//! font folders' name tables on Windows), on a thread, so opening the popup never waits for it.

#[cfg(not(windows))]
use std::process::Command;

use moosub_core::worker::Worker;
#[cfg(windows)]
use moosub_render::fonts;

use crate::pane::Repaint;

/// The family names `fc-list` printed: one line per face, each a comma
/// separated list of the names a family goes by. Sorted, each once.
#[cfg_attr(
    all(windows, not(test)),
    expect(dead_code, reason = "fc-list is not run on Windows")
)]
pub(super) fn parse(listing: &str) -> Vec<String> {
    let mut names: Vec<String> = listing
        .lines()
        .flat_map(|line| line.split(','))
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect();
    names.sort_unstable();
    names.dedup();
    names
}

/// The installed families: `fc-list`'s, or none where it is missing (the
/// text field still works).
#[cfg(not(windows))]
fn installed() -> Vec<String> {
    let listing = match Command::new("fc-list")
        .args(["--format", "%{family}\\n"])
        .output()
    {
        Ok(output) if output.status.success() => {
            String::from_utf8_lossy(&output.stdout).into_owned()
        }
        Ok(output) => {
            log::warn!("fc-list failed: {}", output.status);
            String::new()
        }
        Err(error) => {
            log::warn!("fc-list did not run: {error}");
            String::new()
        }
    };
    parse(&listing)
}

/// The installed families: Windows has no fontconfig, so the font
/// folders' name tables answer.
#[cfg(windows)]
fn installed() -> Vec<String> {
    fonts::family_names(&fonts::system_font_dirs())
}

/// Asks for the families once, on first use.
#[derive(Debug, Default)]
pub(super) struct Families {
    /// The `fc-list` run, joined if the popup goes first.
    pending: Option<Worker<(), Vec<String>>>,
    asked: bool,
    names: Vec<String>,
}

impl Families {
    /// The families so far: none until `fc-list` has answered.
    pub(super) fn get(&mut self, repaint: &Repaint) -> &[String] {
        if !self.asked {
            self.asked = true;
            let wake = repaint.waker();
            let started = Worker::spawn("font-families", move |_, tx| {
                if tx.send(installed()).is_ok() {
                    wake();
                }
            });
            self.pending = started.ok();
        }
        if let Some(rx) = &self.pending
            && let Some(names) = rx.try_recv()
        {
            self.names = names;
            self.pending = None;
        }
        &self.names
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn families_are_sorted_split_and_unique() {
        let listing = "Noto Sans,Noto Sans Regular\nArial\n\nNoto Sans\n  DejaVu Sans  \n";
        assert_eq!(
            parse(listing),
            ["Arial", "DejaVu Sans", "Noto Sans", "Noto Sans Regular"]
        );
    }

    #[test]
    fn no_listing_gives_no_families() {
        assert!(parse("").is_empty());
    }
}
