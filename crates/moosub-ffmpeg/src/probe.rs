//! A video's display shape, read the way mpv (which the editor plays with)
//! shows it.
//!
//! Core keeps the per-file cache
//! ([`AspectCache`](moosub_core::media::video_aspect::AspectCache)) and
//! takes the probe as a closure; [`probe_shape`] is that closure, and
//! [`shape_of`] reads the JSON `ffprobe` prints, which core leaves out.

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use ffmpeg_next::{self as ff, codec, media::Type};
use moosub_core::media::backend::VideoInfo;
use moosub_core::media::video_aspect::Shape;
use serde_json::Value;

/// How long `ffprobe` may take, as in Python.
const TIMEOUT: Duration = Duration::from_secs(20);

/// The shape of `path`'s first video stream, from `ffprobe`; `None` when
/// it fails, takes too long or finds no picture. Without `ffprobe` on the
/// `PATH` (Windows has none) the linked ffmpeg reads the header instead,
/// which does not see a container crop.
pub fn probe_shape(path: &Path) -> Option<Shape> {
    let Some(stdout) = run_ffprobe(path) else {
        return if ffprobe_is_missing() {
            header_shape(path)
        } else {
            None
        };
    };
    let json: Value = serde_json::from_str(&stdout).ok()?;
    shape_of(json.get("streams")?.get(0)?)
}

/// Whether `ffprobe` can't be started at all.
fn ffprobe_is_missing() -> bool {
    Command::new("ffprobe")
        .arg("-version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
}

/// The shape of the first video stream, from the file's header read with
/// the linked ffmpeg: its size at its sample aspect ratio.
pub fn header_shape(path: &Path) -> Option<Shape> {
    crate::source::init().ok()?;
    let input = ff::format::input(path).ok()?;
    let video = input
        .streams()
        .best(Type::Video)
        .and_then(|stream| codec::context::Context::from_parameters(stream.parameters()).ok())
        .and_then(|context| context.decoder().video().ok())?;
    let sar = video.aspect_ratio();
    let sample = if sar.numerator() > 0 && sar.denominator() > 0 {
        f64::from(sar)
    } else {
        1.0
    };
    Shape::of(&VideoInfo {
        width: video.width(),
        height: video.height(),
        sample_aspect: sample,
        ..VideoInfo::default()
    })
}

fn run_ffprobe(path: &Path) -> Option<String> {
    let mut child = Command::new("ffprobe")
        .args(["-v", "error", "-select_streams", "v:0", "-show_entries"])
        .arg(
            "stream=width,height,sample_aspect_ratio\
             :stream_side_data=crop_left,crop_right,crop_top,crop_bottom",
        )
        .args(["-of", "json"])
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().ok()? {
            break status;
        }
        if started.elapsed() > TIMEOUT {
            // best effort: it is being given up on either way
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        thread::sleep(Duration::from_millis(5));
    };
    if !status.success() {
        return None;
    }
    let mut stdout = String::new();
    child.stdout.take()?.read_to_string(&mut stdout).ok()?;
    Some(stdout)
}

/// The display shape of an `ffprobe` video stream as mpv shows it: its
/// picture less any container crop (Matroska's `PixelCrop`), at its
/// sample aspect ratio. With a crop, ffmpeg works the sample aspect out
/// against the cropped picture but mpv against the whole one, so it is
/// taken back to that. `None` when the size is missing or empty.
pub fn shape_of(stream: &Value) -> Option<Shape> {
    let full_width = int(stream.get("width")?)?;
    let full_height = int(stream.get("height")?)?;
    let (mut width, mut height) = (full_width, full_height);
    if let Some(sides) = stream.get("side_data_list") {
        for side in sides.as_array()? {
            let crop = |key: &str| side.get(key).map_or(Some(0), int);
            width -= crop("crop_left")? + crop("crop_right")?;
            height -= crop("crop_top")? + crop("crop_bottom")?;
        }
    }
    if width <= 0 || height <= 0 {
        return None;
    }
    let sample = ratio(
        stream
            .get("sample_aspect_ratio")
            .and_then(Value::as_str)
            .unwrap_or(""),
    );
    #[expect(
        clippy::cast_precision_loss,
        reason = "picture sizes are far below 2^52"
    )]
    let (width_f, height_f, full_width_f, full_height_f) = (
        width as f64,
        height as f64,
        full_width as f64,
        full_height as f64,
    );
    let sample = sample * (width_f / full_width_f) / (height_f / full_height_f);
    Some(Shape {
        aspect: width_f * sample / height_f,
        width: u32::try_from(width).ok()?,
        height: u32::try_from(height).ok()?,
    })
}

/// A JSON value as Python's `int()` reads it: a number (truncated) or a
/// string of one.
fn int(value: &Value) -> Option<i64> {
    match value {
        Value::Number(number) => number.as_i64().or_else(|| {
            #[expect(
                clippy::cast_possible_truncation,
                reason = "int() truncates a float the same way"
            )]
            number.as_f64().map(|float| float.trunc() as i64)
        }),
        Value::String(text) => text.trim().parse().ok(),
        _ => None,
    }
}

/// A ratio written `num:den` as a number; 1 when missing, unknown
/// (`0:1`) or malformed.
pub fn ratio(text: &str) -> f64 {
    let mut parts = text.split(':').map(|part| part.trim().parse::<i64>());
    let (Some(Ok(num)), Some(Ok(den)), None) = (parts.next(), parts.next(), parts.next()) else {
        return 1.0;
    };
    if den == 0 {
        return 1.0;
    }
    #[expect(
        clippy::cast_precision_loss,
        reason = "aspect terms are small integers"
    )]
    let value = num as f64 / den as f64;
    if value > 0.0 { value } else { 1.0 }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    #[test]
    fn sample_aspect_ratios_read_as_numbers() {
        for (text, value) in [
            ("1:1", 1.0),
            ("4:3", 4.0 / 3.0),
            ("0:1", 1.0),
            ("", 1.0),
            ("N/A", 1.0),
            ("1:0", 1.0),
            ("-4:3", 1.0),
            ("4:3:1", 1.0),
        ] {
            assert!(close(ratio(text), value), "{text}");
        }
    }

    #[test]
    fn a_container_crop_is_taken_off_the_picture_as_mpv_takes_it() {
        // a 4:3 picture pillarboxed in 1920x1080, cropped by the container
        // and left at a display size of 1920x1080, which mpv applies to the
        // frame before the crop: ffprobe reads that as a 4:3 sample aspect
        let stream = json!({
            "width": 1920,
            "height": 1080,
            "sample_aspect_ratio": "4:3",
            "side_data_list": [
                {"side_data_type": "Frame Cropping", "crop_left": 240, "crop_right": 240}
            ],
        });
        let shape = shape_of(&stream).unwrap();
        assert!(close(shape.aspect, 4.0 / 3.0), "{shape:?}");
        assert_eq!((shape.width, shape.height), (1440, 1080));
    }

    #[test]
    fn a_stream_without_a_crop_is_its_size_times_its_sample_aspect() {
        let stream = json!({"width": 1440, "height": 1080, "sample_aspect_ratio": "4:3"});
        assert!(close(shape_of(&stream).unwrap().aspect, 16.0 / 9.0));
        let square = json!({"width": "640", "height": 480});
        assert!(close(shape_of(&square).unwrap().aspect, 4.0 / 3.0));
    }

    #[test]
    fn a_stream_without_a_size_has_no_aspect() {
        for stream in [
            json!({"sample_aspect_ratio": "1:1"}),
            json!({"width": 0, "height": 1080}),
            json!({"width": "wide", "height": 1080}),
            json!({"width": 100, "height": 100, "side_data_list": [{"crop_left": 100}]}),
        ] {
            assert_eq!(shape_of(&stream), None, "{stream}");
        }
    }

    #[test]
    fn a_missing_file_has_no_shape() {
        let missing = Path::new(env!("CARGO_MANIFEST_DIR")).join("no such video.mkv");
        assert_eq!(probe_shape(&missing), None);
    }
}
