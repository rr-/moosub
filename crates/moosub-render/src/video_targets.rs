//! Port of `bubblesub2/video_targets.py`: where a frontend wants video
//! frames delivered (a terminal cell grid, or a native window), and the
//! terminal's cell size in pixels.
//!
//! These are frontend knowledge; the rest of moosub only passes them
//! through to whichever renderer the frontend set up.

/// Where the video goes in a terminal: cells and pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoGeometry {
    pub left: u32,
    pub top: u32,
    pub cols: u32,
    pub rows: u32,
    pub width_px: u32,
    pub height_px: u32,
}

/// Where a frontend wants its frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoRenderTarget {
    /// Drawn into terminal cells; `terminal_size` is columns by rows.
    Terminal {
        geometry: VideoGeometry,
        terminal_size: (u32, u32),
    },
    /// Drawn into a native window.
    Widget {
        window_id: u64,
        width_px: u32,
        height_px: u32,
    },
}

/// What a cell is assumed to be when the terminal doesn't say.
pub const FALLBACK_CELL_SIZE: (u32, u32) = (10, 20);

/// One cell's width and height in pixels, from the terminal's size in
/// cells and pixels; the fallback when any of them is unknown (zero).
pub fn cell_size_of(rows: u16, cols: u16, width_px: u16, height_px: u16) -> (u32, u32) {
    if rows == 0 || cols == 0 || width_px == 0 || height_px == 0 {
        return FALLBACK_CELL_SIZE;
    }
    (
        u32::from(width_px / cols).max(1),
        u32::from(height_px / rows).max(1),
    )
}

/// The cell size of the terminal on standard output, as `TIOCGWINSZ`
/// reports it; the fallback when it isn't a terminal or won't say.
#[cfg(unix)]
pub fn terminal_cell_size() -> (u32, u32) {
    let mut size = libc::winsize {
        ws_row: 0,
        ws_col: 0,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: TIOCGWINSZ writes one `winsize` through the pointer, which
    // points at a live, writable one; on failure it writes nothing.
    let result = unsafe { libc::ioctl(libc::STDOUT_FILENO, libc::TIOCGWINSZ, &raw mut size) };
    if result != 0 {
        return FALLBACK_CELL_SIZE;
    }
    cell_size_of(size.ws_row, size.ws_col, size.ws_xpixel, size.ws_ypixel)
}

/// The cell size of the terminal; terminals here never say.
#[cfg(not(unix))]
pub fn terminal_cell_size() -> (u32, u32) {
    FALLBACK_CELL_SIZE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cell_is_the_pixels_over_the_cells() {
        assert_eq!(cell_size_of(24, 80, 800, 480), (10, 20));
        assert_eq!(cell_size_of(50, 200, 1600, 1100), (8, 22));
        assert_eq!(cell_size_of(10, 10, 5, 5), (1, 1), "never below a pixel");
    }

    #[test]
    fn an_unknown_size_falls_back() {
        assert_eq!(cell_size_of(24, 80, 0, 0), FALLBACK_CELL_SIZE);
        assert_eq!(cell_size_of(0, 80, 800, 480), FALLBACK_CELL_SIZE);
    }

    #[test]
    fn the_cell_size_is_never_zero() {
        let (width, height) = terminal_cell_size();
        assert!(width > 0 && height > 0);
    }
}
