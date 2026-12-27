//! The two file formats the capture commands write, by hand: there is no
//! image or audio crate here. The PNG is uncompressed (stored deflate
//! blocks); what matters is that every reader opens it.

/// A mono, 16-bit PCM WAV of `samples` (clipped to -1..=1) at `sample_rate`.
pub(super) fn wav(samples: &[f32], sample_rate: u32) -> Vec<u8> {
    let data_len = u32::try_from(samples.len().saturating_mul(2)).unwrap_or(u32::MAX - 36);
    let mut out = Vec::with_capacity(44 + samples.len() * 2);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16_u32.to_le_bytes());
    out.extend_from_slice(&1_u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1_u16.to_le_bytes()); // mono
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&sample_rate.saturating_mul(2).to_le_bytes());
    out.extend_from_slice(&2_u16.to_le_bytes()); // bytes per frame
    out.extend_from_slice(&16_u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for sample in samples {
        #[expect(
            clippy::cast_possible_truncation,
            reason = "clamped to the i16 range first; the cut matches numpy's astype"
        )]
        let pcm = (sample.clamp(-1.0, 1.0) * 32767.0) as i16;
        out.extend_from_slice(&pcm.to_le_bytes());
    }
    out
}

const STORED_BLOCK: usize = 65535;

/// An 8-bit RGB PNG of `rgb` (`width * height * 3` bytes, rows from the
/// top, no padding); `None` when the size does not match.
pub(super) fn png(width: u32, height: u32, rgb: &[u8]) -> Option<Vec<u8>> {
    let row = width as usize * 3;
    if width == 0 || height == 0 || rgb.len() != row * height as usize {
        return None;
    }
    // each scanline gets a filter byte of 0 (none)
    let mut raw = Vec::with_capacity((row + 1) * height as usize);
    for line in rgb.chunks_exact(row) {
        raw.push(0);
        raw.extend_from_slice(line);
    }
    let blocks = raw.chunks(STORED_BLOCK);
    let last = blocks.len() - 1;
    let mut zlib = Vec::with_capacity(raw.len() + blocks.len() * 5 + 6);
    zlib.extend_from_slice(&[0x78, 0x01]);
    for (index, part) in blocks.enumerate() {
        zlib.push(u8::from(index == last));
        let len = u16::try_from(part.len()).expect("a block is at most 65535");
        zlib.extend_from_slice(&len.to_le_bytes());
        zlib.extend_from_slice(&(!len).to_le_bytes());
        zlib.extend_from_slice(part);
    }
    let mut adler = Adler::default();
    adler.update(&raw);
    zlib.extend_from_slice(&adler.finish().to_be_bytes());

    let mut out = Vec::with_capacity(zlib.len() + 64);
    out.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
    let mut header = Vec::with_capacity(13);
    header.extend_from_slice(&width.to_be_bytes());
    header.extend_from_slice(&height.to_be_bytes());
    header.extend_from_slice(&[8, 2, 0, 0, 0]); // 8 bit, RGB, no interlace
    chunk(&mut out, *b"IHDR", &header);
    chunk(&mut out, *b"IDAT", &zlib);
    chunk(&mut out, *b"IEND", &[]);
    Some(out)
}

fn chunk(out: &mut Vec<u8>, kind: [u8; 4], data: &[u8]) {
    let len = u32::try_from(data.len()).expect("a chunk is under 4 GiB");
    out.extend_from_slice(&len.to_be_bytes());
    let start = out.len();
    out.extend_from_slice(&kind);
    out.extend_from_slice(data);
    let crc = crc32(&out[start..]);
    out.extend_from_slice(&crc.to_be_bytes());
}

const CRC_TABLE: [u32; 256] = {
    let mut table = [0; 256];
    let mut n = 0_u32;
    while n < 256 {
        let mut c = n;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 == 1 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
            k += 1;
        }
        table[n as usize] = c;
        n += 1;
    }
    table
};

fn crc32(bytes: &[u8]) -> u32 {
    !bytes.iter().fold(!0_u32, |crc, &byte| {
        CRC_TABLE[((crc ^ u32::from(byte)) & 0xFF) as usize] ^ (crc >> 8)
    })
}

/// The Adler-32 checksum zlib ends with.
struct Adler {
    a: u32,
    b: u32,
}

impl Default for Adler {
    fn default() -> Self {
        Self { a: 1, b: 0 }
    }
}

impl Adler {
    fn update(&mut self, bytes: &[u8]) {
        // 5552 bytes cannot overflow a u32 before the reduction
        for part in bytes.chunks(5552) {
            for &byte in part {
                self.a += u32::from(byte);
                self.b += self.a;
            }
            self.a %= 65521;
            self.b %= 65521;
        }
    }

    const fn finish(&self) -> u32 {
        (self.b << 16) | self.a
    }
}

/// `YYYYmmdd_HHMMSS` of `secs` since the Unix epoch, in UTC (there is no
/// time zone database here).
pub(super) fn timestamp(secs: u64) -> String {
    let days = i64::try_from(secs / 86400).unwrap_or(0);
    let rest = secs % 86400;
    // the civil-from-days algorithm (Howard Hinnant's)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let mp = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}{month:02}{day:02}_{:02}{:02}{:02}",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wav_header_and_samples_are_pcm16() {
        let bytes = wav(&[0.0, 1.0, -1.0, 2.0, 0.5], 8000);
        assert_eq!(&bytes[..4], b"RIFF");
        assert_eq!(&bytes[8..16], b"WAVEfmt ");
        assert_eq!(u32::from_le_bytes(bytes[24..28].try_into().unwrap()), 8000);
        assert_eq!(u32::from_le_bytes(bytes[40..44].try_into().unwrap()), 10);
        assert_eq!(bytes.len(), 44 + 10);
        let pcm: Vec<i16> = bytes[44..]
            .chunks(2)
            .map(|pair| i16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        assert_eq!(pcm, [0, 32767, -32767, 32767, 16383]);
    }

    #[test]
    fn known_checksums() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        let mut adler = Adler::default();
        adler.update(b"Wikipedia");
        assert_eq!(adler.finish(), 0x11E6_0398);
    }

    /// Reads back the stored blocks of a PNG made here.
    fn pixels(png: &[u8]) -> (u32, u32, Vec<u8>) {
        assert_eq!(&png[..8], &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
        let width = u32::from_be_bytes(png[16..20].try_into().unwrap());
        let height = u32::from_be_bytes(png[20..24].try_into().unwrap());
        let mut at = 8;
        let mut zlib = Vec::new();
        while at < png.len() {
            let len = u32::from_be_bytes(png[at..at + 4].try_into().unwrap()) as usize;
            let kind = &png[at + 4..at + 8];
            let data = &png[at + 8..at + 8 + len];
            let crc = u32::from_be_bytes(png[at + 8 + len..at + 12 + len].try_into().unwrap());
            assert_eq!(crc, crc32(&png[at + 4..at + 8 + len]), "{kind:?}");
            if kind == b"IDAT" {
                zlib.extend_from_slice(data);
            }
            at += 12 + len;
        }
        let mut raw = Vec::new();
        let mut at = 2;
        loop {
            let last = zlib[at] == 1;
            let len = usize::from(u16::from_le_bytes([zlib[at + 1], zlib[at + 2]]));
            let nlen = u16::from_le_bytes([zlib[at + 3], zlib[at + 4]]);
            assert_eq!(usize::from(!nlen), len);
            raw.extend_from_slice(&zlib[at + 5..at + 5 + len]);
            at += 5 + len;
            if last {
                break;
            }
        }
        let mut adler = Adler::default();
        adler.update(&raw);
        assert_eq!(zlib[at..], adler.finish().to_be_bytes());
        let row = width as usize * 3 + 1;
        let rgb = raw
            .chunks(row)
            .flat_map(|line| {
                assert_eq!(line[0], 0, "no filter");
                line[1..].iter().copied()
            })
            .collect();
        (width, height, rgb)
    }

    #[test]
    fn a_png_round_trips_through_its_stored_blocks() {
        let rgb: Vec<u8> = (0..4 * 3 * 3)
            .map(|n| u8::try_from(n * 7 % 256).unwrap())
            .collect();
        let bytes = png(4, 3, &rgb).unwrap();
        assert_eq!(pixels(&bytes), (4, 3, rgb));
    }

    #[test]
    fn a_big_png_spans_several_blocks() {
        // 200 * 3 + 1 bytes a row, 400 rows: well past 65535
        let rgb: Vec<u8> = (0..200 * 3 * 400)
            .map(|n| u8::try_from(n % 251).unwrap())
            .collect();
        let bytes = png(200, 400, &rgb).unwrap();
        assert_eq!(pixels(&bytes), (200, 400, rgb));
    }

    #[test]
    fn a_wrong_size_is_no_png() {
        assert!(png(2, 2, &[0; 11]).is_none());
        assert!(png(0, 2, &[]).is_none());
    }

    #[test]
    fn the_timestamp_is_civil_time() {
        assert_eq!(timestamp(0), "19700101_000000");
        assert_eq!(
            timestamp(951_782_400 + 3600 * 23 + 59 * 60 + 59),
            "20000229_235959"
        );
        assert_eq!(timestamp(1_800_000_000), "20270115_080000");
    }
}
