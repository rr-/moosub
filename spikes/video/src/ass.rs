//! Minimal libass binding: a hand-written `extern "C"` block for the
//! dozen functions the spike needs (no -sys crate builds against
//! libass 0.17 without pulling bindgen in for no gain), wrapped in a safe
//! `Subtitles` type. This is the only module with `unsafe`.

#![allow(unsafe_code)]

use std::ffi::{CString, c_char, c_int, c_longlong, c_void};
use std::ptr::NonNull;

#[repr(C)]
struct AssLibrary {
    _private: [u8; 0],
}
#[repr(C)]
struct AssRenderer {
    _private: [u8; 0],
}
#[repr(C)]
struct AssTrack {
    _private: [u8; 0],
}

/// Mirrors `ASS_Image` from ass.h (0.17).
#[repr(C)]
struct AssImage {
    w: c_int,
    h: c_int,
    stride: c_int,
    bitmap: *const u8,
    color: u32,
    dst_x: c_int,
    dst_y: c_int,
    next: *const AssImage,
    kind: c_int,
}

const ASS_FONTPROVIDER_AUTODETECT: c_int = 1;

type MsgCallback = extern "C" fn(c_int, *const c_char, *mut c_void, *mut c_void);

#[link(name = "ass")]
unsafe extern "C" {
    fn ass_library_init() -> *mut AssLibrary;
    fn ass_library_done(lib: *mut AssLibrary);
    fn ass_set_message_cb(lib: *mut AssLibrary, cb: MsgCallback, data: *mut c_void);
    fn ass_renderer_init(lib: *mut AssLibrary) -> *mut AssRenderer;
    fn ass_renderer_done(r: *mut AssRenderer);
    fn ass_set_frame_size(r: *mut AssRenderer, w: c_int, h: c_int);
    fn ass_set_storage_size(r: *mut AssRenderer, w: c_int, h: c_int);
    fn ass_set_fonts(
        r: *mut AssRenderer,
        default_font: *const c_char,
        default_family: *const c_char,
        dfp: c_int,
        config: *const c_char,
        update: c_int,
    );
    fn ass_read_memory(
        lib: *mut AssLibrary,
        buf: *mut c_char,
        size: usize,
        codepage: *const c_char,
    ) -> *mut AssTrack;
    fn ass_free_track(track: *mut AssTrack);
    fn ass_render_frame(
        r: *mut AssRenderer,
        track: *mut AssTrack,
        now: c_longlong,
        detect_change: *mut c_int,
    ) -> *const AssImage;
}

/// libass logs font matching chatter at every level; drop it. The
/// `va_list` arrives as an opaque pointer we never touch.
extern "C" fn quiet(_level: c_int, _fmt: *const c_char, _args: *mut c_void, _data: *mut c_void) {}

/// One libass bitmap, borrowed until the next render call.
pub struct Image<'a> {
    pub w: usize,
    pub h: usize,
    pub stride: usize,
    /// Alpha coverage, `stride * (h - 1) + w` bytes.
    pub bitmap: &'a [u8],
    /// RGBA with inverted alpha (0 = opaque), as libass reports it.
    pub color: u32,
    pub x: i32,
    pub y: i32,
}

pub struct Subtitles {
    lib: NonNull<AssLibrary>,
    renderer: NonNull<AssRenderer>,
    track: NonNull<AssTrack>,
    frame_size: (i32, i32),
}

// libass objects are used from one thread at a time; the UI thread owns them.
unsafe impl Send for Subtitles {}

impl Subtitles {
    pub fn new(script: &str, storage: (u32, u32)) -> Option<Self> {
        let mut buf = script.as_bytes().to_vec();
        let family = CString::new("sans-serif").ok()?;
        // SAFETY: plain libass calls; every pointer is checked before use
        // and `buf` outlives `ass_read_memory`, which copies it.
        unsafe {
            let lib = NonNull::new(ass_library_init())?;
            ass_set_message_cb(lib.as_ptr(), quiet, std::ptr::null_mut());
            let renderer = NonNull::new(ass_renderer_init(lib.as_ptr()))?;
            ass_set_storage_size(renderer.as_ptr(), storage.0 as c_int, storage.1 as c_int);
            ass_set_frame_size(renderer.as_ptr(), storage.0 as c_int, storage.1 as c_int);
            ass_set_fonts(
                renderer.as_ptr(),
                std::ptr::null(),
                family.as_ptr(),
                ASS_FONTPROVIDER_AUTODETECT,
                std::ptr::null(),
                1,
            );
            let track = NonNull::new(ass_read_memory(
                lib.as_ptr(),
                buf.as_mut_ptr().cast(),
                buf.len(),
                std::ptr::null(),
            ))?;
            Some(Self {
                lib,
                renderer,
                track,
                frame_size: (storage.0 as i32, storage.1 as i32),
            })
        }
    }

    /// Sets the output size in pixels (the on-screen video rect), so
    /// glyphs rasterize at display resolution. Returns whether it changed.
    pub fn set_frame_size(&mut self, w: i32, h: i32) -> bool {
        if self.frame_size == (w, h) || w <= 0 || h <= 0 {
            return false;
        }
        self.frame_size = (w, h);
        // SAFETY: renderer is live for self's lifetime.
        unsafe { ass_set_frame_size(self.renderer.as_ptr(), w, h) };
        true
    }

    /// Renders the frame at `ms`. Calls `each` for every bitmap only when
    /// libass reports a change (or `force`); returns whether it did.
    pub fn render(&mut self, ms: i64, force: bool, mut each: impl FnMut(Image<'_>)) -> bool {
        let mut change: c_int = 0;
        // SAFETY: renderer and track are live; the returned list stays
        // valid until the next ass_render_frame, and `each` cannot keep
        // the borrowed slices past this call.
        unsafe {
            let mut img =
                ass_render_frame(self.renderer.as_ptr(), self.track.as_ptr(), ms, &mut change);
            if change == 0 && !force {
                return false;
            }
            while let Some(i) = img.as_ref() {
                if i.w > 0 && i.h > 0 {
                    let (w, h, stride) = (i.w as usize, i.h as usize, i.stride as usize);
                    let len = stride * (h - 1) + w;
                    each(Image {
                        w,
                        h,
                        stride,
                        bitmap: std::slice::from_raw_parts(i.bitmap, len),
                        color: i.color,
                        x: i.dst_x,
                        y: i.dst_y,
                    });
                }
                let _ = i.kind;
                img = i.next;
            }
        }
        true
    }
}

impl Drop for Subtitles {
    fn drop(&mut self) {
        // SAFETY: each handle was created in `new` and is freed once.
        unsafe {
            ass_free_track(self.track.as_ptr());
            ass_renderer_done(self.renderer.as_ptr());
            ass_library_done(self.lib.as_ptr());
        }
    }
}
