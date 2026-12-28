//! `probe_shape`'s fallback when there is no `ffprobe`: the linked
//! ffmpeg reads the header.

mod common;

use moosub_ffmpeg::probe::header_shape;

#[test]
fn the_header_gives_the_size_and_sample_aspect() {
    #[rustfmt::skip]
    let Some(path) = common::media(
        "wide-pixels.mkv",
        &[
            "-f", "lavfi", "-i", "testsrc2=size=320x240:rate=12:duration=0.5",
            "-vf", "setsar=4/3", "-c:v", "mpeg4",
        ],
    ) else {
        return;
    };
    let shape = header_shape(&path).unwrap();
    assert_eq!((shape.width, shape.height), (320, 240));
    assert!(
        (shape.aspect - 320.0 * 4.0 / 3.0 / 240.0).abs() < 1e-6,
        "{shape:?}"
    );
}
