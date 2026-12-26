//! numpy's `.npz` files, the on-disk format of bubblesub2's bin caches
//! (`np.savez` / `np.load` in `bubblesub2/media/bin_cache.py`), so a
//! cache written by either editor is read by the other.
//!
//! An `.npz` is a zip of `.npy` arrays. Only what the caches use is
//! supported: stored (uncompressed) members, C order, and the dtypes in
//! [`Dtype`]. numpy writes each member with a zip64 extra field even when
//! small; the reader skips it, and the writer writes plain zip entries,
//! which numpy reads (it refuses nothing under 4 GiB). Reading borrows
//! each array from the file's bytes; writing streams borrowed slices.

use std::fmt;
use std::io::{self, Write};

const NPY_MAGIC: &[u8] = b"\x93NUMPY";
const LOCAL_SIG: u32 = 0x0403_4b50;
const CENTRAL_SIG: u32 = 0x0201_4b50;
const END_SIG: u32 = 0x0605_4b50;

/// An array's element type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dtype {
    U8,
    Bool,
    I64,
}

impl Dtype {
    const fn descr(self) -> &'static str {
        match self {
            Self::U8 => "|u1",
            Self::Bool => "|b1",
            Self::I64 => "<i8",
        }
    }

    fn from_descr(descr: &str) -> Option<Self> {
        [Self::U8, Self::Bool, Self::I64]
            .into_iter()
            .find(|dtype| dtype.descr() == descr)
    }

    pub const fn size(self) -> usize {
        match self {
            Self::U8 | Self::Bool => 1,
            Self::I64 => 8,
        }
    }
}

/// Why an `.npz` could not be read or written.
#[derive(Debug)]
pub enum NpzError {
    Io(io::Error),
    /// Not a zip of `.npy` arrays this module reads.
    Format(&'static str),
}

impl fmt::Display for NpzError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => error.fmt(f),
            Self::Format(why) => write!(f, "not a bin cache: {why}"),
        }
    }
}

impl std::error::Error for NpzError {}

impl From<io::Error> for NpzError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// One array, borrowed from the file's bytes.
#[derive(Debug, Clone, Copy)]
pub struct Array<'a> {
    pub dtype: Dtype,
    /// At most four dimensions, which is all the caches use; unused
    /// trailing ones are absent from `ndim`.
    dims: [usize; 4],
    ndim: usize,
    pub data: &'a [u8],
}

impl Array<'_> {
    pub fn shape(&self) -> &[usize] {
        &self.dims[..self.ndim]
    }

    /// A 0-d `<i8` array's value.
    pub fn scalar_i64(&self) -> Option<i64> {
        if self.dtype != Dtype::I64 || self.ndim != 0 {
            return None;
        }
        Some(i64::from_le_bytes(self.data.try_into().ok()?))
    }
}

fn u16_at(bytes: &[u8], at: usize) -> Result<usize, NpzError> {
    let raw = bytes.get(at..at + 2).ok_or(NpzError::Format("truncated"))?;
    Ok(usize::from(u16::from_le_bytes([raw[0], raw[1]])))
}

fn u32_at(bytes: &[u8], at: usize) -> Result<u32, NpzError> {
    let raw = bytes.get(at..at + 4).ok_or(NpzError::Format("truncated"))?;
    Ok(u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]))
}

fn usize_at(bytes: &[u8], at: usize) -> Result<usize, NpzError> {
    usize::try_from(u32_at(bytes, at)?).map_err(|_| NpzError::Format("too big"))
}

/// The arrays of an `.npz`, by member name without `.npy`, in file
/// order.
pub fn read(bytes: &[u8]) -> Result<Vec<(&str, Array<'_>)>, NpzError> {
    let end = (0..=bytes.len().saturating_sub(22))
        .rev()
        .find(|&at| u32_at(bytes, at).is_ok_and(|sig| sig == END_SIG))
        .ok_or(NpzError::Format("no zip directory"))?;
    let count = u16_at(bytes, end + 10)?;
    let mut at = usize_at(bytes, end + 16)?;
    let mut arrays = Vec::with_capacity(count);
    for _ in 0..count {
        if u32_at(bytes, at)? != CENTRAL_SIG {
            return Err(NpzError::Format("bad zip directory"));
        }
        if u16_at(bytes, at + 10)? != 0 {
            return Err(NpzError::Format("compressed member"));
        }
        let size = usize_at(bytes, at + 24)?;
        let name_len = u16_at(bytes, at + 28)?;
        let skip = name_len + u16_at(bytes, at + 30)? + u16_at(bytes, at + 32)?;
        let local = usize_at(bytes, at + 42)?;
        let name = bytes
            .get(at + 46..at + 46 + name_len)
            .and_then(|name| std::str::from_utf8(name).ok())
            .ok_or(NpzError::Format("bad member name"))?;
        at += 46 + skip;
        if u32_at(bytes, local)? != LOCAL_SIG {
            return Err(NpzError::Format("bad member header"));
        }
        let start = local + 30 + u16_at(bytes, local + 26)? + u16_at(bytes, local + 28)?;
        let member = bytes
            .get(start..start + size)
            .ok_or(NpzError::Format("truncated member"))?;
        let name = name.strip_suffix(".npy").unwrap_or(name);
        arrays.push((name, parse_npy(member)?));
    }
    Ok(arrays)
}

/// The value of `key` in an npy header dict, up to the next `, '` or `}`.
fn header_value<'h>(header: &'h str, key: &str) -> Option<&'h str> {
    let rest = &header[header.find(&format!("'{key}':"))? + key.len() + 3..];
    let rest = rest.trim_start();
    if rest.starts_with('(') {
        return Some(&rest[..=rest.find(')')?]);
    }
    let end = rest.find([',', '}'])?;
    Some(rest[..end].trim().trim_matches('\''))
}

fn parse_npy(member: &[u8]) -> Result<Array<'_>, NpzError> {
    let bad = NpzError::Format("bad npy header");
    if !member.starts_with(NPY_MAGIC) || member.len() < 10 {
        return Err(bad);
    }
    let (len, start) = match member[6] {
        1 => (u16_at(member, 8)?, 10),
        2 | 3 => (usize_at(member, 8)?, 12),
        _ => return Err(bad),
    };
    let header = member
        .get(start..start + len)
        .and_then(|header| std::str::from_utf8(header).ok())
        .ok_or(NpzError::Format("bad npy header"))?;
    let dtype = header_value(header, "descr")
        .and_then(Dtype::from_descr)
        .ok_or(NpzError::Format("unsupported dtype"))?;
    if header_value(header, "fortran_order") != Some("False") {
        return Err(NpzError::Format("not C order"));
    }
    let shape = header_value(header, "shape").ok_or(NpzError::Format("no shape"))?;
    let mut dims = [0; 4];
    let mut ndim = 0;
    for part in shape.trim_matches(['(', ')']).split(',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let slot = dims
            .get_mut(ndim)
            .ok_or(NpzError::Format("too many dims"))?;
        *slot = part.parse().map_err(|_| NpzError::Format("bad shape"))?;
        ndim += 1;
    }
    let count: usize = dims[..ndim].iter().product();
    let data = member
        .get(start + len..)
        .and_then(|data| data.get(..count * dtype.size()))
        .ok_or(NpzError::Format("truncated array"))?;
    Ok(Array {
        dtype,
        dims,
        ndim,
        data,
    })
}

/// The npy header numpy writes for an array (format 1.0, padded with
/// spaces to a multiple of 64 bytes).
fn npy_header(dtype: Dtype, shape: &[usize]) -> Vec<u8> {
    let dims = if let [one] = shape {
        format!("({one},)")
    } else {
        let parts: Vec<String> = shape.iter().map(usize::to_string).collect();
        format!("({})", parts.join(", "))
    };
    let mut dict = format!(
        "{{'descr': '{}', 'fortran_order': False, 'shape': {dims}, }}",
        dtype.descr()
    );
    let total = NPY_MAGIC.len() + 4 + dict.len() + 1;
    dict.extend(std::iter::repeat_n(' ', total.next_multiple_of(64) - total));
    dict.push('\n');
    let mut header = Vec::with_capacity(10 + dict.len());
    header.extend_from_slice(NPY_MAGIC);
    header.extend_from_slice(&[1, 0]);
    let len = u16::try_from(dict.len()).expect("headers are short");
    header.extend_from_slice(&len.to_le_bytes());
    header.extend_from_slice(dict.as_bytes());
    header
}

const fn crc_table() -> [u32; 256] {
    let mut table = [0; 256];
    let mut i = 0;
    while i < 256 {
        #[expect(clippy::cast_possible_truncation, reason = "i < 256")]
        let mut crc = i as u32;
        let mut bit = 0;
        while bit < 8 {
            crc = if crc & 1 == 0 {
                crc >> 1
            } else {
                (crc >> 1) ^ 0xEDB8_8320
            };
            bit += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
}

static CRC_TABLE: [u32; 256] = crc_table();

fn crc32(crc: u32, bytes: &[u8]) -> u32 {
    !bytes.iter().fold(!crc, |crc, &byte| {
        CRC_TABLE[usize::from(crc.to_le_bytes()[0] ^ byte)] ^ (crc >> 8)
    })
}

struct Entry {
    name: String,
    crc: u32,
    size: u32,
    offset: u32,
}

/// Writes an `.npz` member by member.
pub struct Writer<W> {
    out: W,
    offset: u64,
    entries: Vec<Entry>,
}

impl<W> fmt::Debug for Writer<W> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Writer")
            .field("offset", &self.offset)
            .field("members", &self.entries.len())
            .finish_non_exhaustive()
    }
}

fn too_big() -> NpzError {
    NpzError::Format("over 4 GiB")
}

impl<W: Write> Writer<W> {
    pub const fn new(out: W) -> Self {
        Self {
            out,
            offset: 0,
            entries: Vec::new(),
        }
    }

    fn put(&mut self, bytes: &[u8]) -> Result<(), NpzError> {
        self.out.write_all(bytes)?;
        self.offset += bytes.len() as u64;
        Ok(())
    }

    /// Add array `name` of `shape`, its elements' bytes in `data`.
    pub fn add(
        &mut self,
        name: &str,
        dtype: Dtype,
        shape: &[usize],
        data: &[u8],
    ) -> Result<(), NpzError> {
        let count: usize = shape.iter().product();
        assert_eq!(
            data.len(),
            count * dtype.size(),
            "{name}: data does not fit its shape"
        );
        let header = npy_header(dtype, shape);
        let crc = crc32(crc32(0, &header), data);
        let size = u32::try_from(header.len() + data.len()).map_err(|_| too_big())?;
        let offset = u32::try_from(self.offset).map_err(|_| too_big())?;
        let file_name = format!("{name}.npy");
        let name_len = u16::try_from(file_name.len()).map_err(|_| NpzError::Format("long name"))?;
        let mut local = Vec::with_capacity(30 + file_name.len());
        local.extend_from_slice(&LOCAL_SIG.to_le_bytes());
        // version 2.0, no flags, stored, a zero DOS time (1980-01-01)
        local.extend_from_slice(&[20, 0, 0, 0, 0, 0, 0, 0, 0x21, 0]);
        local.extend_from_slice(&crc.to_le_bytes());
        local.extend_from_slice(&size.to_le_bytes());
        local.extend_from_slice(&size.to_le_bytes());
        local.extend_from_slice(&name_len.to_le_bytes());
        local.extend_from_slice(&[0, 0]);
        local.extend_from_slice(file_name.as_bytes());
        self.put(&local)?;
        self.put(&header)?;
        self.put(data)?;
        self.entries.push(Entry {
            name: file_name,
            crc,
            size,
            offset,
        });
        Ok(())
    }

    /// Write the zip directory and hand back the output.
    pub fn finish(mut self) -> Result<W, NpzError> {
        let start = u32::try_from(self.offset).map_err(|_| too_big())?;
        let mut central = Vec::new();
        for entry in &self.entries {
            central.extend_from_slice(&CENTRAL_SIG.to_le_bytes());
            central.extend_from_slice(&[20, 3, 20, 0, 0, 0, 0, 0, 0, 0, 0x21, 0]);
            central.extend_from_slice(&entry.crc.to_le_bytes());
            central.extend_from_slice(&entry.size.to_le_bytes());
            central.extend_from_slice(&entry.size.to_le_bytes());
            let name_len = u16::try_from(entry.name.len()).expect("checked in add");
            central.extend_from_slice(&name_len.to_le_bytes());
            // no extra or comment, disk 0, no internal attributes, and
            // the external attributes of a 0644 file
            central.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xa4, 0x81]);
            central.extend_from_slice(&entry.offset.to_le_bytes());
            central.extend_from_slice(entry.name.as_bytes());
        }
        let count = u16::try_from(self.entries.len()).map_err(|_| too_big())?;
        let size = u32::try_from(central.len()).map_err(|_| too_big())?;
        central.extend_from_slice(&END_SIG.to_le_bytes());
        central.extend_from_slice(&[0, 0, 0, 0]);
        central.extend_from_slice(&count.to_le_bytes());
        central.extend_from_slice(&count.to_le_bytes());
        central.extend_from_slice(&size.to_le_bytes());
        central.extend_from_slice(&start.to_le_bytes());
        central.extend_from_slice(&[0, 0]);
        self.put(&central)?;
        self.out.flush()?;
        Ok(self.out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `np.savez(path, data=np.arange(24, dtype=np.uint8).reshape(2, 3, 4),
    /// computed=np.array([True, False]), version=2)` from numpy 2.4.
    static FIXTURE: &[u8] = include_bytes!("npz_fixture.npz");

    fn find<'a>(arrays: &[(&str, Array<'a>)], name: &str) -> Array<'a> {
        arrays.iter().find(|(n, _)| *n == name).expect(name).1
    }

    #[test]
    fn reads_what_numpy_wrote() {
        let arrays = read(FIXTURE).unwrap();
        let names: Vec<&str> = arrays.iter().map(|(name, _)| *name).collect();
        assert_eq!(names, ["data", "computed", "version"]);
        let data = find(&arrays, "data");
        assert_eq!((data.dtype, data.shape()), (Dtype::U8, &[2, 3, 4][..]));
        assert_eq!(data.data, (0..24).collect::<Vec<u8>>());
        let computed = find(&arrays, "computed");
        assert_eq!((computed.dtype, computed.data), (Dtype::Bool, &[1, 0][..]));
        assert_eq!(find(&arrays, "version").scalar_i64(), Some(2));
    }

    #[test]
    fn writes_npy_headers_byte_for_byte_as_numpy() {
        let arrays = read(FIXTURE).unwrap();
        let member = |name: &str| {
            let data = find(&arrays, name).data;
            let start = data.as_ptr() as usize - FIXTURE.as_ptr() as usize;
            &FIXTURE[start - 128..start]
        };
        assert_eq!(npy_header(Dtype::U8, &[2, 3, 4]), member("data"));
        assert_eq!(npy_header(Dtype::Bool, &[2]), member("computed"));
        assert_eq!(npy_header(Dtype::I64, &[]), member("version"));
    }

    #[test]
    fn what_it_writes_reads_back() {
        let mut writer = Writer::new(Vec::new());
        writer
            .add("data", Dtype::U8, &[2, 2], &[1, 2, 3, 4])
            .unwrap();
        writer
            .add("version", Dtype::I64, &[], &2_i64.to_le_bytes())
            .unwrap();
        let bytes = writer.finish().unwrap();
        let arrays = read(&bytes).unwrap();
        assert_eq!(find(&arrays, "data").data, [1, 2, 3, 4]);
        assert_eq!(find(&arrays, "version").scalar_i64(), Some(2));
    }

    #[test]
    fn the_crc_is_zips() {
        assert_eq!(crc32(0, b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn garbage_is_an_error() {
        assert!(read(b"not a zip at all, just some bytes").is_err());
        assert!(read(&FIXTURE[..FIXTURE.len() / 2]).is_err());
    }
}
