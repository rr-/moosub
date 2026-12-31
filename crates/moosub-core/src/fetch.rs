//! Downloads over HTTPS and reading what they bring: the shared parts of
//! the furigana dictionary's download and the updater's.

use std::sync::Arc;
use std::time::Duration;

/// An HTTPS agent that gives up when it hears nothing for a while, so a
/// stalled connection ends in a failure rather than hanging; `body` is
/// how long reading a whole body may take.
pub(crate) fn agent(body: Duration) -> ureq::Agent {
    // ring's provider has no post-quantum key exchange, which is why
    // rustls deprecates it; neither download needs one
    #[allow(deprecated, reason = "no post-quantum key exchange is needed here")]
    let provider = rustls::crypto::ring::default_provider();
    ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_recv_response(Some(Duration::from_secs(30)))
        .timeout_recv_body(Some(body))
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .unversioned_rustls_crypto_provider(Arc::new(provider))
                .build(),
        )
        .build()
        .into()
}

/// The contents of the file named `name` in a tar archive (the
/// directory it sits in is ignored).
pub(crate) fn tar_entry<'a>(tar: &'a [u8], name: &str) -> Option<&'a [u8]> {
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

#[cfg(test)]
mod tests {
    use super::*;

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
