//! Port of the libass half of `bubblesub2/libass.py`: the library, a
//! renderer and one track, behind a safe owner.
//!
//! Python loads libass with ctypes; here it is a hand-written `extern
//! "C"` block for the functions moosub uses (no -sys crate builds against
//! libass 0.17 without bindgen, for no gain), and [`Libass`] owns the
//! three handles together so none can outlive the library it came from.
//! This module and `video_targets`' ioctl are the crate's only `unsafe`.
//!
//! A rendered frame is lent, never allocated: libass keeps its images
//! until the next render call, and [`Libass::render`] copies each one's
//! coverage rows into a buffer it keeps (libass leaves the bytes past a
//! row's width uninitialised, so they can't be lent as they are), then
//! calls back with a [`SubtitleImage`] borrowing it.

use std::ffi::{CStr, CString, c_char, c_int, c_longlong, c_void};
use std::path::Path;
use std::ptr::{self, NonNull};

use moosub_core::media::backend::MediaError;
use moosub_core::media::subtitle_render::{Change, ImageKind, RenderSize, SubtitleImage};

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

/// `ASS_Image` from ass.h (0.17; later releases only append fields).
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

const FONTPROVIDER_NONE: c_int = 0;
const FONTPROVIDER_AUTODETECT: c_int = 1;
const IMAGE_TYPE_OUTLINE: c_int = 1;
const IMAGE_TYPE_SHADOW: c_int = 2;

/// The `va_list` arrives as an opaque pointer that is never touched.
type MessageCallback = extern "C" fn(c_int, *const c_char, *mut c_void, *mut c_void);

#[link(name = "ass")]
unsafe extern "C" {
    fn ass_library_init() -> *mut AssLibrary;
    fn ass_library_done(library: *mut AssLibrary);
    fn ass_set_message_cb(library: *mut AssLibrary, callback: MessageCallback, data: *mut c_void);
    fn ass_set_fonts_dir(library: *mut AssLibrary, dir: *const c_char);
    fn ass_renderer_init(library: *mut AssLibrary) -> *mut AssRenderer;
    fn ass_renderer_done(renderer: *mut AssRenderer);
    fn ass_set_frame_size(renderer: *mut AssRenderer, width: c_int, height: c_int);
    fn ass_set_storage_size(renderer: *mut AssRenderer, width: c_int, height: c_int);
    fn ass_set_margins(renderer: *mut AssRenderer, t: c_int, b: c_int, l: c_int, r: c_int);
    fn ass_set_use_margins(renderer: *mut AssRenderer, use_margins: c_int);
    fn ass_set_fonts(
        renderer: *mut AssRenderer,
        default_font: *const c_char,
        default_family: *const c_char,
        provider: c_int,
        config: *const c_char,
        update: c_int,
    );
    fn ass_read_memory(
        library: *mut AssLibrary,
        buf: *mut c_char,
        size: usize,
        codepage: *const c_char,
    ) -> *mut AssTrack;
    fn ass_new_track(library: *mut AssLibrary) -> *mut AssTrack;
    fn ass_process_codec_private(track: *mut AssTrack, data: *const c_char, size: c_int);
    fn ass_process_chunk(
        track: *mut AssTrack,
        data: *const c_char,
        size: c_int,
        timecode: c_longlong,
        duration: c_longlong,
    );
    fn ass_flush_events(track: *mut AssTrack);
    fn ass_free_track(track: *mut AssTrack);
    fn ass_render_frame(
        renderer: *mut AssRenderer,
        track: *mut AssTrack,
        now: c_longlong,
        detect_change: *mut c_int,
    ) -> *const AssImage;
}

/// libass logs font matching chatter at every level: drop it.
extern "C" fn quiet(_level: c_int, _fmt: *const c_char, _args: *mut c_void, _data: *mut c_void) {}

/// Where libass looks for fonts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FontSetup {
    /// A directory whose fonts are loaded besides the system's.
    pub dir: Option<CString>,
    /// Ask fontconfig (or the platform's provider) too; without it only
    /// the directory's fonts exist, which is what tests pin a font with.
    pub system: bool,
    /// The family a style's missing font falls back to.
    pub default_family: CString,
}

impl Default for FontSetup {
    fn default() -> Self {
        Self {
            dir: None,
            system: true,
            default_family: c"sans-serif".to_owned(),
        }
    }
}

impl FontSetup {
    /// The system's fonts and those in `dir`.
    pub fn with_dir(dir: Option<&Path>) -> Self {
        Self {
            dir: dir.and_then(path_cstring),
            ..Self::default()
        }
    }
}

fn path_cstring(path: &Path) -> Option<CString> {
    CString::new(path.as_os_str().as_encoded_bytes()).ok()
}

fn to_int(value: usize) -> Result<c_int, MediaError> {
    c_int::try_from(value).map_err(|_| MediaError::Decode("subtitles too large".to_owned()))
}

fn size_int(value: u32) -> c_int {
    c_int::try_from(value).unwrap_or(c_int::MAX)
}

/// Where the video sits in libass's frame: the bands around it, in
/// pixels. mpv hands libass the whole window with the letterbox as
/// margins and `use_margins` off (`--sub-ass-force-margins=no`, its
/// default and what bubblesub's player ran): lines are laid out at the
/// window's resolution, placed on the video and cut at its edges, as
/// libass clips to the video when it may not use the margins.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Margins {
    pub top: u32,
    pub bottom: u32,
    pub left: u32,
    pub right: u32,
}

/// A libass library, renderer and at most one track, freed together.
#[derive(Debug)]
pub struct Libass {
    library: NonNull<AssLibrary>,
    renderer: NonNull<AssRenderer>,
    track: Option<NonNull<AssTrack>>,
    fonts: FontSetup,
    size: RenderSize,
    margins: Margins,
    /// The current image's coverage, row after row with no padding.
    coverage: Vec<u8>,
}

// SAFETY: libass objects are not thread-safe but have no thread affinity:
// `Libass` owns all three handles exclusively (no copies escape), so
// moving it to another thread moves every use with it.
unsafe impl Send for Libass {}

impl Libass {
    pub fn new(fonts: FontSetup, size: RenderSize) -> Result<Self, MediaError> {
        // SAFETY: `ass_library_init` takes nothing and returns an owned
        // handle or null, checked here.
        let library = NonNull::new(unsafe { ass_library_init() })
            .ok_or_else(|| MediaError::Unavailable("libass did not start".to_owned()))?;
        // SAFETY: `library` is live; `quiet` is a `'static` function that
        // ignores its arguments, and no user data is passed.
        unsafe { ass_set_message_cb(library.as_ptr(), quiet, ptr::null_mut()) };
        // SAFETY: `library` is live; the renderer it returns is checked.
        let Some(renderer) = NonNull::new(unsafe { ass_renderer_init(library.as_ptr()) }) else {
            // SAFETY: `library` is live and freed once, here.
            unsafe { ass_library_done(library.as_ptr()) };
            return Err(MediaError::Unavailable(
                "libass made no renderer".to_owned(),
            ));
        };
        let mut libass = Self {
            library,
            renderer,
            track: None,
            fonts,
            size,
            margins: Margins::default(),
            coverage: Vec::new(),
        };
        libass.apply_size();
        libass.apply_fonts();
        Ok(libass)
    }

    fn apply_size(&mut self) {
        let RenderSize { frame, storage } = self.size;
        let Margins {
            top,
            bottom,
            left,
            right,
        } = self.margins;
        // SAFETY: the renderer is live for `self`'s lifetime.
        unsafe {
            ass_set_frame_size(self.renderer.as_ptr(), size_int(frame.0), size_int(frame.1));
            ass_set_storage_size(
                self.renderer.as_ptr(),
                size_int(storage.0),
                size_int(storage.1),
            );
            ass_set_margins(
                self.renderer.as_ptr(),
                size_int(top),
                size_int(bottom),
                size_int(left),
                size_int(right),
            );
            ass_set_use_margins(self.renderer.as_ptr(), 0);
        }
    }

    fn apply_fonts(&mut self) {
        let dir = self.fonts.dir.as_deref().map_or(ptr::null(), CStr::as_ptr);
        let provider = if self.fonts.system {
            FONTPROVIDER_AUTODETECT
        } else {
            FONTPROVIDER_NONE
        };
        // SAFETY: library and renderer are live; libass copies the
        // strings (null is allowed for both the directory and the
        // config), and `ass_set_fonts` loads the directory's fonts the
        // library now names.
        unsafe {
            ass_set_fonts_dir(self.library.as_ptr(), dir);
            ass_set_fonts(
                self.renderer.as_ptr(),
                ptr::null(),
                self.fonts.default_family.as_ptr(),
                provider,
                ptr::null(),
                1,
            );
        }
    }

    pub fn size(&self) -> RenderSize {
        self.size
    }

    pub fn set_size(&mut self, size: RenderSize) {
        if size != self.size {
            self.size = size;
            self.apply_size();
        }
    }

    pub fn margins(&self) -> Margins {
        self.margins
    }

    /// Places the video `margins` inside the frame from now on (see
    /// [`Margins`]); the frame size is the whole area drawn on.
    pub fn set_margins(&mut self, margins: Margins) {
        if margins != self.margins {
            self.margins = margins;
            self.apply_size();
        }
    }

    pub fn fonts(&self) -> &FontSetup {
        &self.fonts
    }

    /// Look for fonts as `fonts` says from now on; the fonts are found
    /// again only when that changed.
    pub fn set_fonts(&mut self, fonts: FontSetup) {
        if fonts != self.fonts {
            self.fonts = fonts;
            self.apply_fonts();
        }
    }

    pub fn has_track(&self) -> bool {
        self.track.is_some()
    }

    /// Replace the track with the script `text`.
    pub fn read_track(&mut self, text: &str) -> Result<(), MediaError> {
        self.free_track();
        // SAFETY: the library is live; `ass_read_memory` copies the
        // buffer before parsing (it never writes through the pointer,
        // whatever its type says) and returns an owned track or null.
        let track = unsafe {
            ass_read_memory(
                self.library.as_ptr(),
                text.as_ptr().cast::<c_char>().cast_mut(),
                text.len(),
                ptr::null(),
            )
        };
        self.track =
            Some(NonNull::new(track).ok_or_else(|| {
                MediaError::Decode("libass could not read the subtitles".to_owned())
            })?);
        Ok(())
    }

    /// Replace the track with an empty one whose header (Script Info and
    /// styles, Matroska's codec private) is `header`; events come with
    /// [`Libass::replace_events`].
    pub fn header_track(&mut self, header: &str) -> Result<(), MediaError> {
        self.free_track();
        let size = to_int(header.len())?;
        // SAFETY: the library is live; the new track is checked before
        // use, and `ass_process_codec_private` reads `size` bytes of the
        // header, which it copies.
        unsafe {
            let track = NonNull::new(ass_new_track(self.library.as_ptr()))
                .ok_or_else(|| MediaError::Unavailable("libass made no track".to_owned()))?;
            ass_process_codec_private(track.as_ptr(), header.as_ptr().cast(), size);
            self.track = Some(track);
        }
        Ok(())
    }

    /// Drop the track's events and add `chunks`, each a Matroska-style
    /// event (`ReadOrder,Layer,Style,Name,MarginL,MarginR,MarginV,Effect,
    /// Text`) shown from its start for its duration, in ms.
    pub fn replace_events<'a>(
        &mut self,
        chunks: impl IntoIterator<Item = (&'a str, i64, i64)>,
    ) -> Result<(), MediaError> {
        let track = self
            .track
            .ok_or_else(|| MediaError::Decode("no subtitle track".to_owned()))?;
        // SAFETY: the track is live and owned by `self`.
        unsafe { ass_flush_events(track.as_ptr()) };
        for (chunk, start, duration) in chunks {
            let size = to_int(chunk.len())?;
            // SAFETY: the track is live; libass copies the `size` bytes.
            unsafe {
                ass_process_chunk(track.as_ptr(), chunk.as_ptr().cast(), size, start, duration);
            }
        }
        Ok(())
    }

    pub fn free_track(&mut self) {
        if let Some(track) = self.track.take() {
            // SAFETY: the track was made by this library and is freed
            // once: `take` forgets it.
            unsafe { ass_free_track(track.as_ptr()) };
        }
    }

    /// Draw the track at `time_ms`, lending each image to `each` in
    /// painting order.
    pub fn render(&mut self, time_ms: i64, each: &mut dyn FnMut(&SubtitleImage<'_>)) -> Change {
        let Some(track) = self.track else {
            return Change::None;
        };
        let mut change: c_int = 0;
        // SAFETY: renderer and track are live; the image list stays valid
        // until the next render call or until either is freed, neither of
        // which can happen while `self` is borrowed here.
        let mut image = unsafe {
            ass_render_frame(
                self.renderer.as_ptr(),
                track.as_ptr(),
                time_ms,
                &raw mut change,
            )
        };
        // SAFETY: `image` is null or points into the list above.
        while let Some(current) = unsafe { image.as_ref() } {
            if let (Ok(width), Ok(height), Ok(stride)) = (
                usize::try_from(current.w),
                usize::try_from(current.h),
                usize::try_from(current.stride),
            ) && width > 0
                && height > 0
            {
                self.coverage.clear();
                for row in 0..height {
                    // SAFETY: libass allocates `stride * (h - 1) + w`
                    // bytes and initialises the first `w` of each row;
                    // only those are read.
                    let bytes = unsafe {
                        std::slice::from_raw_parts(current.bitmap.add(row * stride), width)
                    };
                    self.coverage.extend_from_slice(bytes);
                }
                let color = current.color.to_be_bytes();
                each(&SubtitleImage {
                    width: current.w.unsigned_abs(),
                    height: current.h.unsigned_abs(),
                    stride: width,
                    coverage: &self.coverage,
                    rgba: [color[0], color[1], color[2], 255 - color[3]],
                    x: current.dst_x,
                    y: current.dst_y,
                    kind: match current.kind {
                        IMAGE_TYPE_OUTLINE => ImageKind::Outline,
                        IMAGE_TYPE_SHADOW => ImageKind::Shadow,
                        _ => ImageKind::Character,
                    },
                });
            }
            image = current.next;
        }
        match change {
            0 => Change::None,
            1 => Change::Moved,
            _ => Change::Content,
        }
    }
}

impl Drop for Libass {
    fn drop(&mut self) {
        self.free_track();
        // SAFETY: both handles were made in `new` and are freed once, the
        // renderer before the library it came from.
        unsafe {
            ass_renderer_done(self.renderer.as_ptr());
            ass_library_done(self.library.as_ptr());
        }
    }
}
