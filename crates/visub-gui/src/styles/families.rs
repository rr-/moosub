//! The installed font families, for the font field's picker and its
//! cycling (Python's `_installed_font_families`: sorted, found once).
//! Qt asked its font database; here fontconfig's `fc-list` answers, on
//! a thread, so opening the popup never waits for it.

use std::process::Command;
use std::sync::mpsc::{Receiver, channel};
use std::thread;

use crate::pane::Repaint;

/// The family names `fc-list` printed: one line per face, each a comma
/// separated list of the names a family goes by. Sorted, each once.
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

/// Asks for the families once, on first use.
#[derive(Debug, Default)]
pub(super) struct Families {
    pending: Option<Receiver<Vec<String>>>,
    asked: bool,
    names: Vec<String>,
}

impl Families {
    /// The families so far: none until `fc-list` has answered.
    pub(super) fn get(&mut self, repaint: &Repaint) -> &[String] {
        if !self.asked {
            self.asked = true;
            let (tx, rx) = channel();
            let wake = repaint.waker();
            let started = thread::Builder::new()
                .name("font-families".to_owned())
                .spawn(move || {
                    // no fc-list: an empty list, the text field still works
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
                    if tx.send(parse(&listing)).is_ok() {
                        wake();
                    }
                });
            if started.is_ok() {
                self.pending = Some(rx);
            }
        }
        if let Some(rx) = &self.pending
            && let Ok(names) = rx.try_recv()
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
