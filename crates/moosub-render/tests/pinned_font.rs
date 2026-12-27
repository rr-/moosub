//! What depends on the font, in a pinned one: libass through the core's
//! traits (the measurer, bubblesub2's `test_autobreak` libass cases, and
//! the renderer) and text outlines (`test_outlines`).

mod support;

use std::fs;
use std::path::PathBuf;

use moosub_core::ass::parse_ass;
use moosub_core::autobreak::TextMeasurer;
use moosub_core::includes::IncludeCache;
use moosub_core::media::subtitle_render::{Change, ImageKind, RenderSize, SubtitleRenderer};
use moosub_render::fonts::{FontBook, FontMatcher};
use moosub_render::measure::LibassMeasurer;
use moosub_render::outlines::{Align, MAX_POINTS, Outline, OutlineOptions, text_outline};
use moosub_render::renderer::AssRenderer;

use support::{FAMILY, pinned_font_dir, pinned_fonts, script};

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

fn book(name: &str) -> Option<FontBook> {
    pinned_font_dir(name).map(|dir| FontBook::new(Some(dir)))
}

fn outline(book: &mut FontBook, text: &str, options: &OutlineOptions) -> Outline {
    text_outline(book, text, FAMILY, 40.0, options).unwrap()
}

fn points(outline: &Outline) -> usize {
    outline.contours.iter().map(Vec::len).sum()
}

fn closed_segments(outline: &Outline) -> impl Iterator<Item = f64> + '_ {
    outline.contours.iter().flat_map(|contour| {
        contour
            .iter()
            .zip(contour.iter().cycle().skip(1))
            .map(|(a, b)| (b.0 - a.0).hypot(b.1 - a.1))
    })
}

#[test]
fn text_is_as_tall_as_its_size_and_flattened() {
    let Some(mut book) = book("outline") else {
        return;
    };
    let outline = outline(&mut book, "Ab", &OutlineOptions::default());
    assert!((outline.height - 40.0).abs() < 1e-6, "{}", outline.height);
    assert!(
        10.0 < outline.width && outline.width < 80.0,
        "{}",
        outline.width
    );
    for contour in &outline.contours {
        for pair in contour.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            assert!((b.0 - a.0).hypot(b.1 - a.1) < 1.5);
        }
    }
    let ys = outline.contours.iter().flatten().map(|&(_, y)| y);
    let (low, high) = ys.fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), y| {
        (lo.min(y), hi.max(y))
    });
    assert!(low >= 0.0 && high <= 40.0, "{low} {high}");
}

#[test]
fn lines_stack_and_align() {
    let Some(mut book) = book("lines") else {
        return;
    };
    let one = outline(&mut book, "Ab", &OutlineOptions::default());
    let right = OutlineOptions {
        align: Align::Right,
        ..OutlineOptions::default()
    };
    let two = outline(&mut book, "Ab\\NAbAb", &right);
    assert!((two.height - 80.0).abs() < 1e-6, "{}", two.height);
    let first_line = two
        .contours
        .iter()
        .flatten()
        .filter(|&&(_, y)| y < 40.0)
        .map(|&(x, _)| x)
        .fold(f64::INFINITY, f64::min);
    assert!(first_line > two.width - one.width - 1.0);
}

#[test]
fn a_missing_font_is_said() {
    let no_fonts: FontMatcher = |_, _, _| None;
    let mut book = FontBook::with_matcher(None, no_fonts);
    let error = text_outline(
        &mut book,
        "Ab",
        "No Such Font Anywhere",
        40.0,
        &OutlineOptions::default(),
    )
    .unwrap_err();
    assert!(error.to_string().contains("No Such Font Anywhere"));
}

#[test]
fn fontconfigs_fallback_for_a_missing_font_is_refused() {
    // fc-match answers every family, with some sans when it isn't installed
    let Some(mut book) = book("fallback") else {
        return;
    };
    assert!(book.find("No Such Font Anywhere", false, false).is_err());
}

#[test]
fn a_tolerance_thins_the_outline_but_keeps_its_step() {
    let Some(mut book) = book("tolerance") else {
        return;
    };
    let step = OutlineOptions {
        step: 2.0,
        ..OutlineOptions::default()
    };
    let plain = outline(&mut book, "Mako", &step);
    let thin = outline(
        &mut book,
        "Mako",
        &OutlineOptions {
            tolerance: 0.05,
            ..step
        },
    );
    assert!(points(&thin) <= points(&plain));
    assert_eq!(thin.contours.len(), plain.contours.len());
    assert!(closed_segments(&thin).all(|length| length <= 2.0 + 1e-9));
    assert_eq!((thin.width, thin.height), (plain.width, plain.height));
}

#[test]
fn specks_are_kept_unless_asked_not_to() {
    // at a tolerance of 2, every glyph of 40 px text is a speck (under
    // 40 px across)
    let Some(mut book) = book("specks") else {
        return;
    };
    let mut count = |tolerance, keep_specks| {
        let options = OutlineOptions {
            tolerance,
            keep_specks,
            ..OutlineOptions::default()
        };
        points(&outline(&mut book, "Mako", &options))
    };
    let plain = count(0.0, true);
    assert_eq!(count(2.0, true), plain);
    assert!(count(2.0, false) < plain);
}

#[test]
fn a_zero_or_nan_step_makes_a_bounded_number_of_points() {
    let Some(mut book) = book("step") else {
        return;
    };
    for step in [0.0, f64::NAN, 1e-300, -1.0] {
        for tolerance in [0.0, 0.05] {
            let options = OutlineOptions {
                step,
                tolerance,
                ..OutlineOptions::default()
            };
            let made = points(&outline(&mut book, "Mako", &options));
            assert!(made <= MAX_POINTS * 2, "step {step}: {made} points");
        }
    }
}
