//! The dictionary behind furigana: `UniDic-MeCab` 2.1.2, the one Python's
//! unidic-lite ships, analysed by vibrato (a Rust `MeCab`) instead of
//! fugashi.
//!
//! The dictionary is vibrato's compiled build of it (BSD-3 under `UniDic`'s
//! triple licence, see its `BSD` file). NINJAL's source stops at 17 feature
//! columns, short of the `kana` one unidic-lite's binary has, so the kana
//! reading is rebuilt from the columns that remain (see `engine::kana`); the readings match Python's on about 9 notes
//! in 10 (see the parity test), the rest being words the richer dictionary
//! splits otherwise. It is downloaded the first time
//! readings are wanted, into `<cache>/dict/unidic-mecab-2.1.2/`, its
//! archive checked against a pinned sha256 first; loading it is done on a
//! background thread, so nothing waits for it. One dictionary serves the
//! whole process: [`SharedMorphology`] is a handle to it, and reads
//! nothing until it is [`Status::Ready`].
//!
//! Only the `furigana` cargo feature carries vibrato and the download.
//! Without it every function here still exists and the dictionary never
//! becomes ready, so callers need no `cfg`.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock};

use crate::furigana::{Morphology, Word};

/// Where the compiled dictionary comes from (vibrato's release v0.5.0).
pub const ARCHIVE_URL: &str =
    "https://github.com/daac-tools/vibrato/releases/download/v0.5.0/unidic-mecab-2_1_2.tar.xz";
/// The archive's sha256.
pub const ARCHIVE_SHA256: &str = "7ae4c5b9c44718f0c015db6b6c30f90cfad445c4b3c84f5456e5497334e80790";
/// The archive's size in bytes, for the progress.
pub const ARCHIVE_SIZE: u64 = 34_047_972;
/// The dictionary's file name inside the archive and in the cache.
const DICTIONARY_FILE: &str = "system.dic.zst";

/// Where the dictionary is in its life.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    /// Nothing was asked for.
    Idle,
    /// Being downloaded: bytes so far of the archive.
    Downloading { done: u64, total: u64 },
    /// Being read from disk.
    Loading,
    /// Readings are available.
    Ready,
    /// It could not be had; why.
    Failed(String),
}

static STATUS: Mutex<Status> = Mutex::new(Status::Idle);
static DIRECTORY: OnceLock<PathBuf> = OnceLock::new();

fn status_lock() -> MutexGuard<'static, Status> {
    STATUS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn set_status(status: Status) {
    *status_lock() = status;
}

/// Where the dictionary lives under the cache directory.
pub fn dictionary_path(cache_dir: &Path) -> PathBuf {
    cache_dir
        .join("dict")
        .join("unidic-mecab-2.1.2")
        .join(DICTIONARY_FILE)
}

/// Tells this module where the cache is, so that [`load_present`] can
/// find a dictionary an earlier run downloaded. The first call wins.
pub fn configure(cache_dir: &Path) {
    let _ = DIRECTORY.set(cache_dir.to_owned());
}

/// How the dictionary stands.
pub fn status() -> Status {
    status_lock().clone()
}

/// Whether this build can read Japanese at all (the `furigana` feature).
pub const fn built() -> bool {
    cfg!(feature = "furigana")
}

/// Starts getting the dictionary on a background thread, downloading it
/// first when `cache_dir` has none; does nothing when that is under way
/// or done. A failure waits in [`status`] and is retried by the next call.
pub fn start(cache_dir: &Path) {
    configure(cache_dir);
    {
        let mut status = status_lock();
        if !matches!(*status, Status::Idle | Status::Failed(_)) {
            return;
        }
        *status = if built() {
            Status::Loading
        } else {
            Status::Failed("built without the furigana feature".into())
        };
    }
    if !built() {
        return;
    }
    let path = dictionary_path(cache_dir);
    let spawned = std::thread::Builder::new()
        .name("furigana".into())
        .spawn(move || {
            if let Err(why) = engine::fetch_and_load(&path) {
                log::warn!("furigana: {why}");
                set_status(Status::Failed(why));
            }
        });
    if let Err(why) = spawned {
        set_status(Status::Failed(why.to_string()));
    }
}

/// [`start`] in the directory [`configure`] was given; nothing without one.
pub fn start_configured() {
    if let Some(directory) = DIRECTORY.get() {
        start(directory);
    }
}

/// Reads the dictionary in the calling thread when it is on disk (never
/// downloading it), for a caller that cannot wait for [`start`], such as
/// a script. Whether readings are available afterwards.
pub fn load_present() -> bool {
    {
        let mut status = status_lock();
        match *status {
            Status::Ready => return true,
            Status::Loading | Status::Downloading { .. } => return false,
            Status::Idle | Status::Failed(_) => {}
        }
        let Some(directory) = DIRECTORY.get() else {
            return false;
        };
        if !built() || !dictionary_path(directory).is_file() {
            return false;
        }
        *status = Status::Loading;
    }
    let Some(directory) = DIRECTORY.get() else {
        return false;
    };
    match engine::load(&dictionary_path(directory)) {
        Ok(()) => true,
        Err(why) => {
            set_status(Status::Failed(why));
            false
        }
    }
}

/// A handle to the process's dictionary: reads once it is ready.
#[derive(Debug, Clone, Copy, Default)]
pub struct SharedMorphology;

impl Morphology for SharedMorphology {
    fn available(&self) -> bool {
        engine::tokenizer().is_some()
    }

    fn analyze<'t>(&self, text: &'t str, out: &mut Vec<Word<'t>>) {
        engine::analyze(text, out);
    }
}

#[cfg(feature = "furigana")]
mod engine {
    use std::fs;
    use std::io::{BufReader, Read, Write};
    use std::path::Path;
    use std::sync::Arc;
    use std::sync::OnceLock;
    use std::time::Duration;

    use sha2::{Digest, Sha256};
    use vibrato::{Dictionary, Tokenizer};

    use super::{ARCHIVE_SHA256, ARCHIVE_SIZE, ARCHIVE_URL, DICTIONARY_FILE, Status, set_status};
    use crate::furigana::Word;
    use crate::scripting::hex_digest;

    static TOKENIZER: OnceLock<Tokenizer> = OnceLock::new();

    /// The feature columns vibrato's build of `UniDic` 2.1.2 keeps (it
    /// stops at `fForm`, short of the `kana` column fugashi reads).
    const L_FORM: usize = 6;
    const ORTH: usize = 8;
    const PRON: usize = 9;
    const GOSHU: usize = 12;

    /// What `UniDic`'s `kana` column would hold: the word's reading as it
    /// is written in kana, where `pron` has 'ー' for a long vowel.
    ///
    /// The column is missing from the dictionary, so it is rebuilt from
    /// `pron`: a final 'ー' becomes the last kana of the word's spelling when
    /// that is う, い or お (行こう, イコー: う), else (and for any other 'ー',
    /// as in 多い, オーイ) the kana the `lForm` has at that place (トーリ is トオリ by トオル), else the one the vowel
    /// before it usually takes.
    fn kana(features: &[&str]) -> Option<String> {
        let get = |at: usize| {
            features
                .get(at)
                .copied()
                .filter(|f| !f.is_empty() && *f != "*")
        };
        let pron = get(PRON)?;
        let l_form: Vec<char> = get(L_FORM).unwrap_or_default().chars().collect();
        let aligned = l_form.len() == pron.chars().count();
        let spelled_last = get(ORTH)
            .and_then(|orth| orth.chars().last())
            .filter(|last| matches!(last, 'う' | 'い' | 'お'))
            .map(katakana);
        let mut kana = String::with_capacity(pron.len());
        let mut previous = None;
        let last = pron.chars().count().saturating_sub(1);
        for (at, character) in pron.chars().enumerate() {
            let written = match character {
                'ー' if at == last && spelled_last.is_some() => spelled_last.unwrap_or(character),
                'ー' if aligned => l_form[at],
                'ー' => lengthen(previous),
                'ズ' | 'ジ' if aligned && l_form[at] == voiced_variant(character) => l_form[at],
                other => other,
            };
            kana.push(written);
            previous = Some(written);
        }
        Some(kana)
    }

    /// ヅ for ズ, ヂ for ジ: what `UniDic`'s kana writes where the
    /// pronunciation is the same.
    const fn voiced_variant(character: char) -> char {
        if character == 'ズ' { 'ヅ' } else { 'ヂ' }
    }

    /// What a long vowel after `previous` is written with when nothing
    /// says: ウ after the お row, イ after the え row.
    fn lengthen(previous: Option<char>) -> char {
        const O_ROW: &str = "オコゴソゾトドノホボポモヨョロヲ";
        const E_ROW: &str = "エケゲセゼテデネヘベペメレ";
        match previous {
            Some(c) if O_ROW.contains(c) => 'ウ',
            Some(c) if E_ROW.contains(c) => 'イ',
            Some(c @ ('ア' | 'イ' | 'ウ')) => c,
            _ => 'ー',
        }
    }

    /// Hiragana to katakana, 0x60 code points up.
    fn katakana(character: char) -> char {
        char::from_u32(u32::from(character) + 0x60).unwrap_or(character)
    }

    pub(super) fn tokenizer() -> Option<&'static Tokenizer> {
        TOKENIZER.get()
    }

    pub(super) fn fetch_and_load(path: &Path) -> Result<(), String> {
        if !path.is_file() {
            download(path)?;
        }
        load(path)
    }

    pub(super) fn load(path: &Path) -> Result<(), String> {
        set_status(Status::Loading);
        let file = fs::File::open(path).map_err(|why| format!("{}: {why}", path.display()))?;
        let decoder = ruzstd::decoding::StreamingDecoder::new(BufReader::new(file))
            .map_err(|why| format!("{}: {why}", path.display()))?;
        let dictionary = Dictionary::read(decoder).map_err(|why| format!("dictionary: {why}"))?;
        let _ = TOKENIZER.set(Tokenizer::new(dictionary));
        set_status(Status::Ready);
        Ok(())
    }

    fn download(path: &Path) -> Result<(), String> {
        set_status(Status::Downloading {
            done: 0,
            total: ARCHIVE_SIZE,
        });
        // a stalled connection ends in a failure, which the next `start`
        // retries, rather than leaving the status at "downloading"
        // ring's provider has no post-quantum key exchange, which is why
        // rustls deprecates it; the dictionary needs none
        #[allow(deprecated, reason = "no post-quantum key exchange is needed here")]
        let provider = rustls::crypto::ring::default_provider();
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_connect(Some(Duration::from_secs(15)))
            .timeout_recv_response(Some(Duration::from_secs(30)))
            .timeout_recv_body(Some(Duration::from_secs(600)))
            .tls_config(
                ureq::tls::TlsConfig::builder()
                    .unversioned_rustls_crypto_provider(Arc::new(provider))
                    .build(),
            )
            .build()
            .into();
        let response = agent
            .get(ARCHIVE_URL)
            .call()
            .map_err(|why| format!("download: {why}"))?;
        let total = response
            .headers()
            .get("content-length")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse().ok())
            .unwrap_or(ARCHIVE_SIZE);
        let mut body = response.into_body();
        let mut reader = body.with_config().limit(1 << 31).reader();
        let capacity = usize::try_from(total).unwrap_or(0);
        let mut archive = Vec::with_capacity(capacity);
        let mut chunk = vec![0; 1 << 16];
        loop {
            let read = reader
                .read(&mut chunk)
                .map_err(|why| format!("download: {why}"))?;
            if read == 0 {
                break;
            }
            archive.extend_from_slice(&chunk[..read]);
            set_status(Status::Downloading {
                done: archive.len() as u64,
                total,
            });
        }
        let digest = hex_digest(Sha256::digest(&archive).as_slice());
        if digest != ARCHIVE_SHA256 {
            return Err(format!(
                "the download's sha256 is {digest}, not {ARCHIVE_SHA256}"
            ));
        }
        let mut tar = Vec::new();
        lzma_rs::xz_decompress(&mut archive.as_slice(), &mut tar)
            .map_err(|why| format!("unpacking: {why}"))?;
        let dictionary = tar_entry(&tar, DICTIONARY_FILE)
            .ok_or_else(|| format!("{DICTIONARY_FILE} is not in the archive"))?;
        store(path, dictionary).map_err(|why| format!("{}: {why}", path.display()))
    }

    /// The contents of the file named `name` in a tar archive (the
    /// directory it sits in is ignored).
    pub(super) fn tar_entry<'a>(tar: &'a [u8], name: &str) -> Option<&'a [u8]> {
        let mut at = 0;
        while let Some(header) = tar.get(at..at + 512) {
            if header.iter().all(|byte| *byte == 0) {
                return None;
            }
            let field = |range: std::ops::Range<usize>| {
                let bytes = &header[range];
                let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
                std::str::from_utf8(&bytes[..end]).ok()
            };
            let size = usize::from_str_radix(field(124..136)?.trim(), 8).ok()?;
            let start = at + 512;
            if field(0..100)?.rsplit('/').next() == Some(name) {
                return tar.get(start..start + size);
            }
            at = start + size.div_ceil(512) * 512;
        }
        None
    }

    fn store(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let partial = path.with_extension("part");
        let mut file = fs::File::create(&partial)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&partial, path)
    }

    pub(super) fn analyze<'t>(text: &'t str, out: &mut Vec<Word<'t>>) {
        let Some(tokenizer) = TOKENIZER.get() else {
            return;
        };
        let mut worker = tokenizer.new_worker();
        worker.reset_sentence(text);
        worker.tokenize();
        for index in 0..worker.num_tokens() {
            let token = worker.token(index);
            let Some(surface) = text.get(token.range_byte()) else {
                continue;
            };
            let features: Vec<&str> = token.feature().split(',').collect();
            let kana = kana(&features);
            let native = features.get(GOSHU) == Some(&"和");
            out.push(Word {
                surface,
                kana,
                native,
            });
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// The columns up to `goshu`: `l_form`, lemma, orth, pron, `orth_base`.
        fn features(l_form: &str, orth: &str, pron: &str, orth_base: &str) -> Vec<String> {
            let lemma = orth_base;
            let columns = ["名詞", "*", "*", "*", "*", "*"];
            let mut all: Vec<String> = columns.iter().map(|c| (*c).to_owned()).collect();
            all.extend([l_form, lemma, orth, pron, orth_base, pron, "和"].map(str::to_owned));
            all
        }

        fn kana_of(l_form: &str, orth: &str, pron: &str, orth_base: &str) -> Option<String> {
            let all = features(l_form, orth, pron, orth_base);
            kana(&all.iter().map(String::as_str).collect::<Vec<_>>())
        }

        #[test]
        fn kana_is_the_pronunciation_with_its_long_vowels_spelled() {
            // (lForm, orth, pron, orthBase) -> kana
            for (input, expected) in [
                (("タベル", "食べ", "タベ", "食べる"), "タベ"),
                (("キョウ", "今日", "キョー", "今日"), "キョウ"),
                (("トオル", "通り", "トーリ", "通る"), "トオリ"),
                (("イク", "行こう", "イコー", "行く"), "イコウ"),
                (("イウ", "言い", "イー", "言う"), "イイ"),
                (("ツヅク", "続い", "ツズイ", "続く"), "ツヅイ"),
                (("オオイ", "多い", "オーイ", "多い"), "オオイ"),
                (("オオキイ", "大きい", "オーキイ", "大きい"), "オオキイ"),
                (("トオイ", "遠い", "トーイ", "遠い"), "トオイ"),
            ] {
                let (l_form, orth, pron, base) = input;
                let kana = kana_of(l_form, orth, pron, base).expect("a reading");
                assert!(kana == expected, "{orth}: {kana}");
            }
        }

        #[test]
        fn a_word_without_a_pronunciation_has_no_kana() {
            assert_eq!(kana_of("", "名無", "*", "名無"), None);
        }

        #[test]
        fn a_file_is_found_in_a_tar() {
            let mut tar = Vec::new();
            for (name, body) in [
                ("d/", &b""[..]),
                ("d/NOTICE", b"hi"),
                ("d/system.dic.zst", b"dict"),
            ] {
                let mut header = [0_u8; 512];
                header[..name.len()].copy_from_slice(name.as_bytes());
                let size = format!("{:011o}", body.len());
                header[124..135].copy_from_slice(size.as_bytes());
                tar.extend_from_slice(&header);
                tar.extend_from_slice(body);
                tar.resize(tar.len().next_multiple_of(512), 0);
            }
            tar.resize(tar.len() + 1024, 0);
            assert_eq!(tar_entry(&tar, "system.dic.zst"), Some(&b"dict"[..]));
            assert_eq!(tar_entry(&tar, "missing"), None);
        }
    }
}

#[cfg(not(feature = "furigana"))]
mod engine {
    use std::path::Path;

    use crate::furigana::Word;

    pub(super) const fn tokenizer() -> Option<&'static ()> {
        None
    }

    pub(super) fn fetch_and_load(_: &Path) -> Result<(), String> {
        Err("built without the furigana feature".into())
    }

    pub(super) fn load(_: &Path) -> Result<(), String> {
        fetch_and_load(Path::new(""))
    }

    pub(super) fn analyze<'t>(_: &'t str, _: &mut Vec<Word<'t>>) {}
}
