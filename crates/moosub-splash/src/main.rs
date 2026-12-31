//! moosub's splash: a small borderless window, strawberry milk with pink
//! spots that wobble and morph, the name in milky letters and the
//! version in the corner, drawn on the CPU so that it is on screen at
//! once and animates whatever the editor's process is busy with.
//!
//! The editor starts it and talks to it in lines. The editor writes
//! `loaded` once it has loaded; the splash answers `over` once that and
//! its hold are past (or a key or click skipped the rest), and goes on
//! animating, above other windows, while the editor's window comes up
//! beneath it. The end of its stdin, whether the editor closed it or
//! died, ends the splash. Its colours are fixed, not the theme's: it
//! paints before any settings are read.

mod frame;
mod noise;
mod title;

use std::io::{BufRead, Write};
use std::num::NonZeroU32;
use std::process::ExitCode;
use std::rc::Rc;
use std::time::{Duration, Instant};

use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition};
use winit::event::{ElementState, StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
#[cfg(target_os = "linux")]
use winit::platform::x11::{WindowAttributesExtX11, WindowType};
use winit::window::{Window, WindowId, WindowLevel};

use crate::frame::{GLOW, Scene, TITLE, VERSION};

/// How long the splash shows at least, counted from when it is first on
/// screen.
const HOLD: Duration = Duration::from_millis(1500);
/// The window's size, in points.
const SIZE: LogicalSize<f64> = LogicalSize::new(320.0, 240.0);
/// One frame's time.
const FRAME: Duration = Duration::from_micros(16_667);

const TITLE_SIZE: f32 = 64.0;
const VERSION_SIZE: f32 = 11.0;
/// How far the glow spreads round the letters, in points.
const GLOW_SPREAD: f32 = 2.5;
/// How opaque the glow is.
const GLOW_ALPHA: f32 = 0.9;

/// What the stdin reader tells the window's loop.
#[derive(Debug)]
enum Note {
    Loaded,
}

fn main() -> ExitCode {
    let verbose = std::env::args().any(|arg| arg == "-v");
    let event_loop = match EventLoop::<Note>::with_user_event().build() {
        Ok(event_loop) => event_loop,
        Err(error) => {
            eprintln!("splash: no event loop: {error}");
            return ExitCode::FAILURE;
        }
    };
    let proxy = event_loop.create_proxy();
    // a line says the editor loaded; the pipe's end, that its window is
    // up (or that it died)
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            if line.is_ok_and(|line| line == "loaded") {
                let _ = proxy.send_event(Note::Loaded);
            }
        }
        std::process::exit(0);
    });
    let mut splash = Splash {
        log_since: verbose.then(Instant::now),
        window: None,
        shown: None,
        loaded: false,
        skipped: false,
        over: false,
        next: None,
    };
    match event_loop.run_app(&mut splash) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("splash: {error}");
            ExitCode::FAILURE
        }
    }
}

/// The window, its drawing surface and what it draws.
struct Shown {
    window: Rc<Window>,
    surface: softbuffer::Surface<Rc<Window>, Rc<Window>>,
    scene: Scene,
}

struct Splash {
    /// When the process started, if it logs (with `-v`).
    log_since: Option<Instant>,
    window: Option<Shown>,
    /// When the first frame was presented: the hold and the animation
    /// count from what was seen.
    shown: Option<Instant>,
    loaded: bool,
    skipped: bool,
    /// Whether the editor was told the splash is over.
    over: bool,
    /// When the next frame is due: frames keep a steady beat, however
    /// long one takes to paint.
    next: Option<Instant>,
}

impl Splash {
    fn log(&self, what: &str) {
        if let Some(since) = self.log_since {
            eprintln!("splash: {what} at {} ms", since.elapsed().as_millis());
        }
    }

    /// Tells the editor once that it may show its window: it has loaded,
    /// and the hold is past or was skipped.
    fn check_over(&mut self, now: Instant) {
        let held = self
            .shown
            .is_some_and(|shown| self.skipped || now >= shown + HOLD);
        if self.over || !self.loaded || !held {
            return;
        }
        self.over = true;
        self.log("over");
        let mut stdout = std::io::stdout();
        let _ = writeln!(stdout, "over").and_then(|()| stdout.flush());
    }

    fn open(&mut self, event_loop: &ActiveEventLoop) -> Result<(), String> {
        let mut attributes = Window::default_attributes()
            .with_title("moosub")
            .with_inner_size(SIZE)
            .with_decorations(false)
            .with_window_level(WindowLevel::AlwaysOnTop);
        if let Some(monitor) = event_loop
            .primary_monitor()
            .or_else(|| event_loop.available_monitors().next())
        {
            let size = SIZE.to_physical::<i32>(monitor.scale_factor());
            let (area, origin) = (monitor.size(), monitor.position());
            #[expect(clippy::cast_possible_wrap, reason = "a monitor's size")]
            let (width, height) = (area.width as i32, area.height as i32);
            attributes = attributes.with_position(PhysicalPosition::new(
                origin.x + (width - size.width) / 2,
                origin.y + (height - size.height) / 2,
            ));
        }
        #[cfg(target_os = "linux")]
        {
            attributes = attributes
                .with_name("moosub-splash", "moosub-splash")
                .with_x11_window_type(vec![WindowType::Splash]);
        }
        let window = Rc::new(
            event_loop
                .create_window(attributes)
                .map_err(|error| error.to_string())?,
        );
        let context = softbuffer::Context::new(Rc::clone(&window)).map_err(|e| e.to_string())?;
        let surface =
            softbuffer::Surface::new(&context, Rc::clone(&window)).map_err(|e| e.to_string())?;
        #[expect(clippy::cast_possible_truncation, reason = "a scale factor")]
        let scene = scene(window.scale_factor() as f32);
        self.window = Some(Shown {
            window,
            surface,
            scene,
        });
        self.log("the window is made");
        Ok(())
    }

    fn redraw(&mut self, event_loop: &ActiveEventLoop) {
        let Some(shown) = &mut self.window else {
            return;
        };
        let size = shown.window.inner_size();
        let (Some(width), Some(height)) =
            (NonZeroU32::new(size.width), NonZeroU32::new(size.height))
        else {
            return;
        };
        let now = Instant::now();
        let t = self
            .shown
            .map_or(0.0, |shown| now.duration_since(shown).as_secs_f32());
        let presented = shown.surface.resize(width, height).is_ok()
            && shown.surface.buffer_mut().is_ok_and(|mut buffer| {
                frame::paint(
                    &shown.scene,
                    t,
                    &mut buffer,
                    width.get() as usize,
                    height.get() as usize,
                );
                buffer.present().is_ok()
            });
        if presented && self.shown.is_none() {
            self.shown = Some(now);
            self.log("viewable");
        }
        if let Some(since) = self.log_since
            && self.next.is_none()
        {
            eprintln!(
                "splash: a frame took {} ms to paint at {} ms",
                now.elapsed().as_millis(),
                since.elapsed().as_millis()
            );
        }
        self.check_over(now);
        // on the beat; a frame that ran late skips to the next one ahead
        let mut next = self.next.unwrap_or(now) + FRAME;
        let after = Instant::now();
        while next <= after {
            next += FRAME;
        }
        self.next = Some(next);
        event_loop.set_control_flow(ControlFlow::WaitUntil(next));
    }
}

/// The title and version, set at `scale` pixels a point.
fn scene(scale: f32) -> Scene {
    let font = title::font();
    Scene {
        scale,
        title: title::title(
            &font,
            "moosub",
            TITLE_SIZE * scale,
            TITLE,
            GLOW,
            GLOW_ALPHA,
            GLOW_SPREAD * scale,
        ),
        version: title::plain(&font, &version(), VERSION_SIZE * scale, VERSION),
    }
}

/// The build for the corner: `r<N>` as `:version` and the releases
/// number it, or the crate's version outside a git checkout.
fn version() -> String {
    version_of(env!("MOOSUB_BUILD_NUMBER"))
}

fn version_of(number: &str) -> String {
    if number.is_empty() {
        concat!("v", env!("CARGO_PKG_VERSION")).to_owned()
    } else {
        format!("r{number}")
    }
}

impl ApplicationHandler<Note> for Splash {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_none()
            && let Err(error) = self.open(event_loop)
        {
            eprintln!("splash: no window: {error}");
            event_loop.exit();
        }
    }

    fn new_events(&mut self, _event_loop: &ActiveEventLoop, cause: StartCause) {
        if matches!(cause, StartCause::ResumeTimeReached { .. })
            && let Some(shown) = &self.window
        {
            shown.window.request_redraw();
        }
    }

    fn user_event(&mut self, _event_loop: &ActiveEventLoop, note: Note) {
        match note {
            Note::Loaded => {
                self.log("the editor loaded");
                self.loaded = true;
                self.check_over(Instant::now());
            }
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::RedrawRequested => self.redraw(event_loop),
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                if let Some(shown) = &mut self.window {
                    #[expect(clippy::cast_possible_truncation, reason = "a scale factor")]
                    let scale = scale_factor as f32;
                    shown.scene = scene(scale);
                }
            }
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                self.skipped = true;
                self.check_over(Instant::now());
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                ..
            } => {
                self.skipped = true;
                self.check_over(Instant::now());
            }
            WindowEvent::CloseRequested => event_loop.exit(),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_corner_shows_the_build_number() {
        assert_eq!(version_of("488"), "r488");
        assert_eq!(version_of(""), concat!("v", env!("CARGO_PKG_VERSION")));
    }
}
