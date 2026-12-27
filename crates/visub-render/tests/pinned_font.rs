//! What depends on the font, in a pinned one: libass through the core's
//! traits (the measurer, bubblesub2's `test_autobreak` libass cases, and
//! the renderer).

mod support;

use std::fs;
use std::path::PathBuf;

use visub_core::ass::parse_ass;
use visub_core::autobreak::TextMeasurer;
use visub_core::includes::IncludeCache;
use visub_core::media::subtitle_render::{Change, ImageKind, RenderSize, SubtitleRenderer};
use visub_render::measure::LibassMeasurer;
use visub_render::renderer::AssRenderer;

use support::{FAMILY, pinned_fonts, script};

const LONG: &str = "Przypłynęłam taki kawał, a tu wcale nie jest ciekawie. Wracam do domu.";
const SIZE: RenderSize = RenderSize {
    frame: (640, 480),
    storage: (640, 480),
};

fn line(text: &str) -> String {
    format!("Dialogue: 0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{text}\n")
}

#[test]
fn text_measures_wider_as_it_grows_and_breaks_count_as_spaces() {
    let Some(fonts) = pinned_fonts("measure") else {
        return;
    };
    let document = parse_ass(&script(""), None).unwrap();
    let mut measurer = LibassMeasurer::new(fonts).unwrap();
    let one = measurer.width(&document, &document.styles, "Default", "Mako");
    let two = measurer.width(&document, &document.styles, "Default", "Mako Mako");
    assert!(one > 40 && one < 120, "{one}");
    assert!(two > 2 * one, "{one} {two}");
    assert_eq!(
        measurer.width(&document, &document.styles, "Default", ""),
        0
    );
    assert_eq!(
        measurer.width(&document, &document.styles, "Default", "Mako\\NMako"),
        two
    );
    assert_eq!(
        measurer.width(&document, &document.styles, "Default", "Mako\\nMako"),
        two
    );
    let long = measurer.width(&document, &document.styles, "Default", LONG);
    assert!(long > 640, "a long line runs past the frame: {long}");
}

#[test]
fn text_is_measured_as_drawn_on_the_videos_shape() {
    let Some(fonts) = pinned_fonts("aspect") else {
        return;
    };
    let document = parse_ass(&script(""), None).unwrap();
    let mut measurer = LibassMeasurer::new(fonts).unwrap();
    let on_4_3 = measurer.width(&document, &document.styles, "Default", LONG);
    measurer.set_aspect(Some(16.0 / 9.0));
    let on_16_9 = measurer.width(&document, &document.styles, "Default", LONG);
    // libass keeps glyphs undistorted: on 16:9, a 4:3 PlayRes's text
    // spans three quarters of the PlayRes width it does on 4:3
    #[expect(clippy::cast_precision_loss, reason = "pixel widths")]
    let ratio = on_16_9 as f64 / on_4_3 as f64;
    assert!((ratio - 0.75).abs() < 0.02, "{on_4_3} {on_16_9}");
}

#[test]
fn a_changed_style_is_measured_again() {
    let Some(fonts) = pinned_fonts("restyle") else {
        return;
    };
    let mut document = parse_ass(&script(""), None).unwrap();
    let mut measurer = LibassMeasurer::new(fonts).unwrap();
    let small = measurer.width(&document, &document.styles, "Default", "Mako");
    document.styles[0].font_size *= 2.0;
    let large = measurer.width(&document, &document.styles, "Default", "Mako");
    assert!(large > small * 3 / 2, "{small} {large}");
}

#[test]
fn a_style_from_an_include_measures_as_the_documents_own_would() {
    let Some(fonts) = pinned_fonts("include") else {
        return;
    };
    let shared = format!(
        "Style: Shared,{FAMILY},64,&H00FFFFFF,&H000000FF,&H00000000,&H00000000,\
         0,0,0,0,100,100,0,0,1,2,2,2,20,20,20,1"
    );
    let with_shared = script("").replace("\n\n[Events]", &format!("\n{shared}\n\n[Events]"));
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("include-styles");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("common.ass"), &with_shared).unwrap();
    let episode = script("").replace("PlayResX", "Include: common.ass\nPlayResX");
    let document = parse_ass(&episode, Some(&dir.join("ep.ass"))).unwrap();
    assert!(document.styles.iter().all(|style| style.name != "Shared"));
    let styles = IncludeCache::new().styles_in_effect(&document);
    let own = parse_ass(&with_shared, None).unwrap();
    let mut measurer = LibassMeasurer::new(fonts).unwrap();
    let included = measurer.width(&document, &styles, "Shared", "Mako");
    assert_eq!(
        included,
        measurer.width(&own, &own.styles, "Shared", "Mako")
    );
    // not libass's fallback: Shared is twice Default's size
    let default = measurer.width(&document, &styles, "Default", "Mako");
    assert!(included > default * 3 / 2, "{default} {included}");
}

#[test]
fn the_renderer_draws_a_line_while_it_is_shown() {
    let Some(fonts) = pinned_fonts("render") else {
        return;
    };
    let mut renderer = AssRenderer::new(fonts, SIZE).unwrap();
    renderer.load_track(&script(&line("Mako"))).unwrap();
    let mut kinds = Vec::new();
    let mut ink = 0_u64;
    let change = renderer.render(1000, &mut |image| {
        kinds.push(image.kind);
        assert_eq!(image.coverage.len(), (image.stride * image.height as usize));
        ink += image.coverage.iter().map(|&c| u64::from(c)).sum::<u64>();
        if image.kind == ImageKind::Character {
            assert_eq!(image.rgba, [255, 255, 255, 255]);
            assert!(image.y > 400, "bottom-aligned: {}", image.y);
        }
    });
    assert_eq!(change, Change::Content);
    assert!(kinds.contains(&ImageKind::Character));
    assert!(kinds.contains(&ImageKind::Outline));
    assert!(kinds.contains(&ImageKind::Shadow));
    assert!(ink > 0);
    assert_eq!(renderer.render(1000, &mut |_| {}), Change::None);
    let mut after = 0;
    renderer.render(6000, &mut |_| after += 1);
    assert_eq!(after, 0, "the line is over");
}

#[test]
fn the_frame_size_scales_what_is_drawn() {
    let Some(fonts) = pinned_fonts("scale") else {
        return;
    };
    let mut renderer = AssRenderer::new(fonts, SIZE).unwrap();
    renderer
        .load_track(&script(&line("{\\an7\\pos(0,0)}Mako")))
        .unwrap();
    let widest = |renderer: &mut AssRenderer| {
        let mut right = 0;
        renderer.render(1000, &mut |image| {
            right = right.max(image.x + i32::try_from(image.width).unwrap());
        });
        right
    };
    let small = widest(&mut renderer);
    renderer.set_size(RenderSize {
        frame: (1280, 960),
        storage: (640, 480),
    });
    let large = widest(&mut renderer);
    assert!((large - 2 * small).abs() <= 4, "{small} {large}");
}

#[test]
fn bad_subtitles_and_no_track_draw_nothing() {
    let Some(fonts) = pinned_fonts("empty") else {
        return;
    };
    let mut renderer = AssRenderer::new(fonts, SIZE).unwrap();
    let mut called = false;
    assert_eq!(renderer.render(0, &mut |_| called = true), Change::None);
    renderer.load_track(&script(&line("Mako"))).unwrap();
    renderer.clear_track();
    assert_eq!(renderer.render(1000, &mut |_| called = true), Change::None);
    assert!(!called);
}
