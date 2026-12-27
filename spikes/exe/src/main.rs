//! Cross-build spike: eframe on wgpu plus vendored Lua 5.4. A Lua
//! snippet decides the window title.

use eframe::egui;
use mlua::Lua;

#[cfg(media)]
mod media {
    use std::ffi::{CStr, c_char, c_int, c_uint, c_void};
    use std::ptr;

    unsafe extern "C" {
        fn av_version_info() -> *const c_char;
        fn avformat_version() -> c_uint;
        fn avcodec_version() -> c_uint;
        fn swscale_version() -> c_uint;
        fn swresample_version() -> c_uint;
        fn ass_library_version() -> c_int;
        fn ass_library_init() -> *mut c_void;
        fn ass_renderer_init(lib: *mut c_void) -> *mut c_void;
        fn ass_set_fonts(
            renderer: *mut c_void,
            default_font: *const c_char,
            default_family: *const c_char,
            dfp: c_int,
            config: *const c_char,
            update: c_int,
        );
        fn av_codec_iterate(opaque: *mut *mut c_void) -> *const c_void;
        fn avformat_open_input(
            ctx: *mut *mut c_void,
            url: *const c_char,
            fmt: *const c_void,
            options: *mut *mut c_void,
        ) -> c_int;
        fn sws_alloc_context() -> *mut c_void;
        fn swr_alloc() -> *mut c_void;
    }

    fn dotted(v: c_uint) -> String {
        format!("{}.{}.{}", v >> 16, (v >> 8) & 0xff, v & 0xff)
    }

    /// Touch the real code paths so the linker keeps them and the size
    /// audit is honest: libass with the autodetected (DirectWrite)
    /// font provider, ffmpeg's codec list and demuxer probing.
    fn exercise() -> String {
        // SAFETY: arguments are valid or null as each API documents;
        // the library and renderer are leaked on purpose (spike).
        unsafe {
            let lib = ass_library_init();
            let renderer = ass_renderer_init(lib);
            // ASS_FONTPROVIDER_AUTODETECT = 1
            ass_set_fonts(renderer, ptr::null(), ptr::null(), 1, ptr::null(), 1);
            let mut it = ptr::null_mut();
            let mut codecs = 0;
            while !av_codec_iterate(&mut it).is_null() {
                codecs += 1;
            }
            let mut ctx = ptr::null_mut();
            let rc = avformat_open_input(
                &mut ctx,
                c"nonexistent.mkv".as_ptr(),
                ptr::null(),
                ptr::null_mut(),
            );
            let (sws, swr) = (sws_alloc_context(), swr_alloc());
            format!(
                "\nass renderer {}, {codecs} codecs, open rc {rc}, sws {} swr {}",
                if renderer.is_null() { "FAILED" } else { "ok" },
                !sws.is_null(),
                !swr.is_null()
            )
        }
    }

    pub fn report() -> String {
        // SAFETY: plain version getters; av_version_info returns a
        // static NUL-terminated string.
        unsafe {
            format!(
                "ffmpeg {} (avformat {}, avcodec {}, swscale {}, swresample {})\nlibass {:#x}",
                CStr::from_ptr(av_version_info()).to_string_lossy(),
                dotted(avformat_version()),
                dotted(avcodec_version()),
                dotted(swscale_version()),
                dotted(swresample_version()),
                ass_library_version(),
            ) + &exercise()
        }
    }
}

#[cfg(not(media))]
mod media {
    pub fn report() -> String {
        "media libraries not linked".into()
    }
}

const SNIPPET: &str = r#"
    moosub = { title = "moosub exe spike (" .. _VERSION .. ")" }
    return moosub.title
"#;

fn main() -> eframe::Result {
    let lua = Lua::new();
    let title: String = lua
        .load(SNIPPET)
        .eval()
        .unwrap_or_else(|e| format!("lua error: {e}"));
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(&title)
            .with_inner_size([640.0, 360.0]),
        ..Default::default()
    };
    eframe::run_native(
        "moosub-spike-exe",
        options,
        Box::new(move |_cc| {
            Ok(Box::new(Spike {
                title,
                media: media::report(),
            }))
        }),
    )
}

struct Spike {
    title: String,
    media: String,
}

impl eframe::App for Spike {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        ui.heading(&self.title);
        ui.label(&self.media);
    }
}
