//! Port of `bubblesub2_qt/style_preview.py` and the preview half of
//! `styles_editor.py`: one line of text in the style being edited,
//! drawn once per background band (dark, light, a busy "video" one),
//! stacked into a single picture.
//!
//! Differences from Python: libass draws it (the same renderer the video
//! uses) instead of a headless mpv, on a worker thread that owns the
//! renderer; the picture comes back over a channel and becomes an egui
//! texture. The canvas is rendered at twice its size so the strip stays sharp when it
//! is stretched over the popup.

use std::fmt::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::thread::{self, JoinHandle};

use eframe::egui::{ColorImage, Context, IconData, TextureHandle, TextureOptions};
use eframe::icon_data;
use moosub_core::ass::{DEFAULT_STYLE_FORMAT, style_line};
use moosub_core::document::AssStyle;
use moosub_core::media::subtitle_render::{RenderSize, SubtitleRenderer};
use moosub_render::blend::{RgbaTarget, blend_rgba};
use moosub_render::fonts;
use moosub_render::libass::FontSetup;
use moosub_render::renderer::AssRenderer;

use crate::pane::Repaint;

const PREVIEW_TEXT: &str = "The quick brown fox";
/// One band's size in the script's own units (Python's `BAND_WIDTH`,
/// `BAND_HEIGHT`): small on purpose, so the text stays big once the
/// strip is stretched to the popup's width.
pub(super) const BAND_WIDTH: u32 = 480;
pub(super) const BAND_HEIGHT: u32 = 90;
/// Dark, light and "mixed".
const BANDS: u32 = 3;
/// Pixels drawn per script unit.
const SCALE: u32 = 2;
const DARK: [u8; 3] = [0x1e, 0x1e, 0x1e];
const LIGHT: [u8; 3] = [0xea, 0xea, 0xea];

/// The strip's height when `width` wide, at the picture's aspect ratio
/// (Python's `extra_height`).
#[expect(clippy::cast_precision_loss, reason = "a few hundred pixels")]
pub(super) fn strip_height(width: f32) -> f32 {
    (width * (BAND_HEIGHT * BANDS) as f32 / BAND_WIDTH as f32).max(1.0)
}

/// The ASS text drawing the preview line of `style`: a script exactly
/// the canvas big, one dialogue per band, force-positioned (`\pos`,
/// `\an5`) at the band's centre whatever the style's own alignment and
/// margins, so it lands in its band, and clipped to it (a big font
/// wraps, and must not spill into the next band). The rest comes from
/// the style.
pub(super) fn preview_ass(style: &AssStyle) -> String {
    let style = AssStyle {
        name: "Default".to_owned(),
        ..style.clone()
    };
    let mut out = format!(
        "[Script Info]\nScriptType: v4.00+\nPlayResX: {BAND_WIDTH}\nPlayResY: {}\n\n\
         [V4+ Styles]\nFormat: {}\n{}\n\n[Events]\n\
         Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n",
        BAND_HEIGHT * BANDS,
        DEFAULT_STYLE_FORMAT.join(", "),
        style_line(&style),
    );
    for band in 0..BANDS {
        let (x, top) = (BAND_WIDTH / 2, band * BAND_HEIGHT);
        let (y, bottom) = (top + BAND_HEIGHT / 2, top + BAND_HEIGHT);
        let _ = writeln!(
            out,
            "Dialogue: 0,0:00:00.00,0:00:05.00,Default,,0,0,0,,\
             {{\\clip(0,{top},{BAND_WIDTH},{bottom})\\pos({x},{y})\\an5}}{PREVIEW_TEXT}"
        );
    }
    out
}

/// Python's busy band: a frame of a video, 480 by 90.
const MIXED_PNG: &[u8] = include_bytes!("mixed_bg.png");

/// The busy band's pixels (RGBA) if the picture decodes at its size.
fn mixed_band() -> Option<IconData> {
    let image = icon_data::from_png_bytes(MIXED_PNG).ok()?;
    (image.width == BAND_WIDTH && image.height == BAND_HEIGHT).then_some(image)
}

/// The busy band when the picture is gone: a diagonal gradient with
/// squares in it.
fn gradient(x: u32, y: u32, width: u32, band_height: u32) -> [u8; 3] {
    let shade = u8::try_from((x + y) * 255 / (width + band_height)).unwrap_or(255);
    let lift = if (x / 40 + y / 40).is_multiple_of(2) {
        40
    } else {
        0
    };
    [
        shade.saturating_add(lift),
        200u8.saturating_sub(shade / 2).saturating_add(lift),
        255 - shade,
    ]
}

/// The backgrounds: the dark band, the light band and the busy one,
/// stretched to the picture's size. Straight RGBA, opaque.
fn backgrounds() -> Vec<u8> {
    let (width, height) = (BAND_WIDTH * SCALE, BAND_HEIGHT * SCALE * BANDS);
    let band_height = BAND_HEIGHT * SCALE;
    let mixed = mixed_band();
    let mut data = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            let rgb = match y / band_height {
                0 => DARK,
                1 => LIGHT,
                _ => {
                    let (u, v) = (x, y % band_height);
                    mixed.as_ref().map_or_else(
                        || gradient(u, v, width, band_height),
                        |image| {
                            let at = ((v / SCALE * BAND_WIDTH + u / SCALE) * 4) as usize;
                            [image.rgba[at], image.rgba[at + 1], image.rgba[at + 2]]
                        },
                    )
                }
            };
            data.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
        }
    }
    data
}

/// What the worker sends back: the picture's size and pixels.
struct Picture {
    size: [usize; 2],
    rgba: Vec<u8>,
}

/// A script to draw, with the directory of extra fonts it needs.
struct Request {
    ass: String,
    fonts_dir: Option<PathBuf>,
}

/// Draws `ass` over `backgrounds` with `renderer`.
fn render(renderer: &mut AssRenderer, backgrounds: &[u8], ass: &str) -> Option<Picture> {
    let (width, height) = (BAND_WIDTH * SCALE, BAND_HEIGHT * SCALE * BANDS);
    renderer.load_track(ass).ok()?;
    let mut rgba = backgrounds.to_vec();
    let mut target = RgbaTarget {
        data: &mut rgba,
        width,
        height,
        stride: (width * 4) as usize,
    };
    renderer.render(1000, &mut |image| blend_rgba(&mut target, image));
    Some(Picture {
        size: [width as usize, height as usize],
        rgba,
    })
}

fn start_renderer(fonts_dir: Option<&Path>) -> Option<AssRenderer> {
    let size = RenderSize {
        frame: (BAND_WIDTH * SCALE, BAND_HEIGHT * SCALE * BANDS),
        storage: (BAND_WIDTH, BAND_HEIGHT * BANDS),
    };
    AssRenderer::new(FontSetup::with_dir(fonts_dir), size)
        .map_err(|error| log::warn!("style preview: libass did not start: {error}"))
        .ok()
}

/// The worker: draws what it is asked, sending `None` for a script that
/// would not load. It ends when the requests do, or without libass.
fn worker(requests: &Receiver<Request>, pictures: &Sender<Option<Picture>>, wake: &impl Fn()) {
    let backgrounds = backgrounds();
    let mut renderer: Option<(Option<PathBuf>, AssRenderer)> = None;
    while let Ok(mut request) = requests.recv() {
        // a burst of edits only draws the last
        while let Ok(newer) = requests.try_recv() {
            request = newer;
        }
        if renderer
            .as_ref()
            .is_none_or(|(dir, _)| *dir != request.fonts_dir)
        {
            let Some(started) = start_renderer(request.fonts_dir.as_deref()) else {
                return;
            };
            renderer = Some((request.fonts_dir.clone(), started));
        }
        let Some((_, renderer)) = renderer.as_mut() else {
            return;
        };
        let picture = render(renderer, &backgrounds, &request.ass);
        if pictures.send(picture).is_err() {
            return;
        }
        wake();
    }
}

/// The running worker and the channels to it.
struct Running {
    requests: Sender<Request>,
    pictures: Receiver<Option<Picture>>,
    handle: Option<JoinHandle<()>>,
}

/// The live preview: asks the worker for a picture when the style (or
/// the fonts directory) changed, and keeps the newest as a texture.
pub(crate) struct Preview {
    running: Option<Running>,
    texture: Option<TextureHandle>,
    /// The style and fonts directory last asked for, so the same ones are
    /// not drawn twice.
    asked: Option<AssStyle>,
    asked_dir: String,
    repaint: Repaint,
}

impl fmt::Debug for Preview {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Preview").finish_non_exhaustive()
    }
}

impl Preview {
    pub(crate) const fn new(repaint: Repaint) -> Self {
        Self {
            running: None,
            texture: None,
            asked: None,
            asked_dir: String::new(),
            repaint,
        }
    }

    /// Draws `style` unless it is what was drawn last with `fonts_dir`
    /// (the setting); starts the worker on the first call, and again if
    /// it died.
    pub(crate) fn show(&mut self, style: &AssStyle, fonts_dir: &str) {
        if self.asked.as_ref() == Some(style) && self.asked_dir == fonts_dir {
            return;
        }
        self.asked = Some(style.clone());
        self.asked_dir.clear();
        self.asked_dir.push_str(fonts_dir);
        if self.running.is_none() {
            self.running = Some(self.start());
        }
        let request = Request {
            ass: preview_ass(style),
            fonts_dir: fonts::resolve(fonts_dir),
        };
        let sent = self
            .running
            .as_ref()
            .is_some_and(|running| running.requests.send(request).is_ok());
        if !sent {
            // the worker is gone: the next change starts another
            self.running = None;
        }
    }

    fn start(&self) -> Running {
        let (requests, requests_rx) = channel();
        let (pictures_tx, pictures) = channel();
        let wake = self.repaint.waker();
        let handle = thread::Builder::new()
            .name("style-preview".to_owned())
            .spawn(move || worker(&requests_rx, &pictures_tx, &wake))
            .map_err(|error| log::warn!("style preview: no thread: {error}"))
            .ok();
        Running {
            requests,
            pictures,
            handle,
        }
    }

    /// The popup closed: the next one draws afresh (Python's `hideEvent`).
    pub(crate) fn forget(&mut self) {
        self.asked = None;
    }

    /// Takes in the newest picture, if one arrived; a script that did not
    /// load clears it.
    pub(crate) fn poll(&mut self, ctx: &Context) -> Option<&TextureHandle> {
        let mut latest = None;
        if let Some(running) = &self.running {
            loop {
                match running.pictures.try_recv() {
                    Ok(picture) => latest = Some(picture),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        log::warn!("style preview: the worker stopped");
                        self.running = None;
                        self.asked = None;
                        break;
                    }
                }
            }
        }
        match latest {
            Some(Some(picture)) => {
                let image = ColorImage::from_rgba_unmultiplied(picture.size, &picture.rgba);
                match &mut self.texture {
                    Some(texture) => texture.set(image, TextureOptions::LINEAR),
                    None => {
                        self.texture =
                            Some(ctx.load_texture("style-preview", image, TextureOptions::LINEAR));
                    }
                }
            }
            Some(None) => self.texture = None,
            None => {}
        }
        self.texture.as_ref()
    }
}

impl Drop for Preview {
    fn drop(&mut self) {
        if let Some(running) = self.running.take() {
            // closing the channel ends the worker's loop
            drop(running.requests);
            if let Some(handle) = running.handle {
                let _ = handle.join();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_strip_keeps_the_pictures_aspect_ratio() {
        assert!((strip_height(480.0) - 270.0).abs() < 1e-3);
        assert!((strip_height(960.0) - 540.0).abs() < 1e-3);
    }

    #[test]
    fn the_script_has_one_centred_line_per_band() {
        let style = AssStyle {
            name: "Alt".to_owned(),
            alignment: 8,
            ..AssStyle::default()
        };
        let ass = preview_ass(&style);
        assert!(ass.contains("PlayResY: 270"));
        assert!(ass.contains("Style: Default,"), "{ass}");
        assert!(!ass.contains("Style: Alt"));
        for y in [45, 135, 225] {
            assert!(
                ass.contains(&format!("\\pos(240,{y})\\an5}}{PREVIEW_TEXT}")),
                "{ass}"
            );
        }
        assert_eq!(ass.matches("Dialogue:").count(), 3);
        assert!(ass.contains("{\\clip(0,90,480,180)\\pos(240,135)"), "{ass}");
    }

    #[test]
    fn the_busy_band_is_python_s_picture() {
        let image = mixed_band().expect("the png decodes at the band's size");
        assert_eq!(image.rgba.len(), (BAND_WIDTH * BAND_HEIGHT * 4) as usize);
        let data = backgrounds();
        let at = (BAND_HEIGHT * SCALE * 2 * BAND_WIDTH * SCALE * 4) as usize;
        assert_eq!(data[at..at + 3], image.rgba[..3]);
    }

    #[test]
    fn backgrounds_are_opaque_and_the_size_of_the_picture() {
        let data = backgrounds();
        assert_eq!(
            data.len(),
            (BAND_WIDTH * SCALE * BAND_HEIGHT * SCALE * BANDS * 4) as usize
        );
        assert!(data.iter().skip(3).step_by(4).all(|&alpha| alpha == 255));
        assert_eq!(data[..3], DARK);
        let light = (BAND_HEIGHT * SCALE * BAND_WIDTH * SCALE * 4) as usize;
        assert_eq!(data[light..light + 3], LIGHT);
    }
}
