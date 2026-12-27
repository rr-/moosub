//! What eframe's window needs from X before it is first shown.
//!
//! eframe creates its window unmapped and maps it after the first frame;
//! winit asks the window manager to maximize it with a message, which a
//! window manager ignores about a window it does not manage yet, so the
//! window would map at its saved size and only then maximize. As GTK and
//! Qt do, this sets the state as a property before the map instead, on a
//! connection of its own.

use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use x11rb::protocol::xproto::{AtomEnum, ConnectionExt, PropMode};
use x11rb::wrapper::ConnectionExt as _;

/// The X window behind `handle`; `None` when it is not X's.
pub(crate) fn window(handle: &impl HasWindowHandle) -> Option<u32> {
    match handle.window_handle().ok()?.as_raw() {
        RawWindowHandle::Xlib(handle) => u32::try_from(handle.window).ok(),
        RawWindowHandle::Xcb(handle) => Some(handle.window.get()),
        _ => None,
    }
}

/// Opens `window`, not yet mapped, maximized.
pub(crate) fn maximize_before_map(window: u32) -> Result<(), Box<dyn std::error::Error>> {
    let (conn, _) = x11rb::connect(None)?;
    let atom = |name: &str| -> Result<u32, Box<dyn std::error::Error>> {
        Ok(conn.intern_atom(false, name.as_bytes())?.reply()?.atom)
    };
    let state = atom("_NET_WM_STATE")?;
    let states = [
        atom("_NET_WM_STATE_MAXIMIZED_VERT")?,
        atom("_NET_WM_STATE_MAXIMIZED_HORZ")?,
    ];
    conn.change_property32(PropMode::REPLACE, window, state, AtomEnum::ATOM, &states)?;
    // a round trip: applied before winit's connection maps the window
    conn.get_input_focus()?.reply()?;
    Ok(())
}
