use crate::hash::READ_BUFFER;
#[cfg(test)]
use crate::hash::format_hash;
use crate::progress::ProgressTracker;
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;
use xxhash_rust::xxh3::Xxh3;

const BLAKE3_MMAP_THRESHOLD: u64 = 128 * 1024;
const HEX_LUT: &[u8; 16] = b"0123456789abcdef";

/// Stack-allocated lowercase hex digest (zero heap allocation on the hot path).
#[derive(Clone, Copy, Debug)]
pub struct HexDigest {
    buf: [u8; 64],
    len: usize,
}

impl HexDigest {
    pub fn from_bytes_32(bytes: [u8; 32]) -> Self {
        let mut buf = [0u8; 64];
        for (i, b) in bytes.into_iter().enumerate() {
            buf[i * 2] = HEX_LUT[(b >> 4) as usize];
            buf[i * 2 + 1] = HEX_LUT[(b & 0x0f) as usize];
        }
        Self { buf, len: 64 }
    }

    pub fn from_u64(val: u64) -> Self {
        let mut buf = [0u8; 64];
        let bytes = val.to_be_bytes();
        for (i, b) in bytes.into_iter().enumerate() {
            buf[i * 2] = HEX_LUT[(b >> 4) as usize];
            buf[i * 2 + 1] = HEX_LUT[(b & 0x0f) as usize];
        }
        Self { buf, len: 16 }
    }

    pub fn as_str(&self) -> &str {
        // SAFETY: `buf[..len]` is populated exclusively from ASCII `HEX_LUT`.
        std::str::from_utf8(&self.buf[..self.len]).expect("hex lut is valid utf-8")
    }
}

impl From<HexDigest> for String {
    fn from(d: HexDigest) -> Self {
        d.as_str().to_owned()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, clap::ValueEnum)]
pub enum Algorithm {
    #[default]
    Sha256,
    Blake3,
    Xxh3,
}

impl Algorithm {
    pub fn tag_name(self) -> &'static str {
        match self {
            Algorithm::Sha256 => "SHA256",
            Algorithm::Blake3 => "BLAKE3",
            Algorithm::Xxh3 => "XXH3",
        }
    }

    #[allow(dead_code)]
    pub fn cli_name(self) -> &'static str {
        match self {
            Algorithm::Sha256 => "sha256",
            Algorithm::Blake3 => "blake3",
            Algorithm::Xxh3 => "xxh3",
        }
    }

    pub fn hex_len(self) -> usize {
        match self {
            Algorithm::Sha256 => 64,
            Algorithm::Blake3 => 64,
            Algorithm::Xxh3 => 16,
        }
    }

    pub fn from_tag(tag: &[u8]) -> Option<Self> {
        match tag {
            b"SHA256" => Some(Algorithm::Sha256),
            b"BLAKE3" => Some(Algorithm::Blake3),
            b"XXH3" => Some(Algorithm::Xxh3),
            _ => None,
        }
    }

    #[allow(dead_code)]
    pub fn hash_reader<R: Read>(self, reader: R) -> io::Result<String> {
        self.hash_reader_with_progress(reader, None)
    }

    pub fn hash_reader_with_progress<R: Read>(
        self,
        reader: R,
        tracker: Option<&ProgressTracker>,
    ) -> io::Result<String> {
        let mut buf = vec![0u8; READ_BUFFER];
        self.hash_reader_with_buf_and_progress(reader, &mut buf, tracker)
    }

    fn hash_reader_digest_with_buf_and_progress<R: Read>(
        self,
        mut reader: R,
        buf: &mut [u8],
        tracker: Option<&ProgressTracker>,
    ) -> io::Result<HexDigest> {
        match self {
            Algorithm::Sha256 => {
                let mut hasher = Sha256::new();
                stream_into(&mut reader, buf, tracker, |chunk| hasher.update(chunk))?;
                Ok(HexDigest::from_bytes_32(hasher.finalize().into()))
            }
            Algorithm::Blake3 => {
                let mut hasher = blake3::Hasher::new();
                stream_into(&mut reader, buf, tracker, |chunk| {
                    hasher.update(chunk);
                })?;
                Ok(HexDigest::from_bytes_32(*hasher.finalize().as_bytes()))
            }
            Algorithm::Xxh3 => {
                let mut hasher = Xxh3::new();
                stream_into(&mut reader, buf, tracker, |chunk| hasher.update(chunk))?;
                Ok(HexDigest::from_u64(hasher.digest()))
            }
        }
    }

    fn hash_reader_with_buf_and_progress<R: Read>(
        self,
        reader: R,
        buf: &mut [u8],
        tracker: Option<&ProgressTracker>,
    ) -> io::Result<String> {
        self.hash_reader_digest_with_buf_and_progress(reader, buf, tracker)
            .map(String::from)
    }

    #[allow(dead_code)]
    pub fn hash_file_with_buf(self, path: &Path, buf: &mut [u8]) -> io::Result<String> {
        self.hash_file_with_progress(path, buf, None)
    }

    pub fn hash_file_digest_with_progress(
        self,
        path: &Path,
        buf: &mut [u8],
        tracker: Option<&ProgressTracker>,
    ) -> io::Result<HexDigest> {
        let mut file = File::open(path)?;
        if self == Algorithm::Blake3 {
            let mmap_len = file
                .metadata()
                .ok()
                .filter(|m| m.is_file() && m.len() >= BLAKE3_MMAP_THRESHOLD)
                .map(|m| m.len());
            if let Some(len) = mmap_len {
                let mut hasher = blake3::Hasher::new();
                if hasher.update_mmap_rayon(path).is_ok() {
                    if let Some(t) = tracker {
                        t.add_bytes(len);
                    }
                    return Ok(HexDigest::from_bytes_32(*hasher.finalize().as_bytes()));
                }
            }
        }
        self.hash_reader_digest_with_buf_and_progress(&mut file, buf, tracker)
    }

    pub fn hash_file_with_progress(
        self,
        path: &Path,
        buf: &mut [u8],
        tracker: Option<&ProgressTracker>,
    ) -> io::Result<String> {
        self.hash_file_digest_with_progress(path, buf, tracker)
            .map(String::from)
    }

    #[allow(dead_code)]
    pub fn hash_file(self, path: &Path) -> io::Result<String> {
        let mut buf = vec![0u8; READ_BUFFER];
        self.hash_file_with_progress(path, &mut buf, None)
    }
}

fn stream_into<R: Read, F: FnMut(&[u8])>(
    reader: &mut R,
    buf: &mut [u8],
    tracker: Option<&ProgressTracker>,
    mut update: F,
) -> io::Result<()> {
    loop {
        match reader.read(buf) {
            Ok(0) => return Ok(()),
            Ok(n) => {
                update(&buf[..n]);
                if let Some(t) = tracker {
                    t.add_bytes(n as u64);
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct TempFile {
        path: PathBuf,
    }

    impl TempFile {
        fn new(label: &str, data: &[u8]) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let id = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "rsum_algo_test_{}_{}_{}.bin",
                label,
                std::process::id(),
                id
            ));
            fs::write(&path, data).expect("write temp file");
            Self { path }
        }
    }

    impl Drop for TempFile {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.path);
        }
    }

    #[test]
    fn metadata_and_tag_parsing() {
        assert_eq!(Algorithm::default(), Algorithm::Sha256);

        assert_eq!(Algorithm::Sha256.tag_name(), "SHA256");
        assert_eq!(Algorithm::Blake3.tag_name(), "BLAKE3");
        assert_eq!(Algorithm::Xxh3.tag_name(), "XXH3");

        assert_eq!(Algorithm::Sha256.cli_name(), "sha256");
        assert_eq!(Algorithm::Blake3.cli_name(), "blake3");
        assert_eq!(Algorithm::Xxh3.cli_name(), "xxh3");

        assert_eq!(Algorithm::Sha256.hex_len(), 64);
        assert_eq!(Algorithm::Blake3.hex_len(), 64);
        assert_eq!(Algorithm::Xxh3.hex_len(), 16);

        assert_eq!(Algorithm::from_tag(b"SHA256"), Some(Algorithm::Sha256));
        assert_eq!(Algorithm::from_tag(b"BLAKE3"), Some(Algorithm::Blake3));
        assert_eq!(Algorithm::from_tag(b"XXH3"), Some(Algorithm::Xxh3));
        assert_eq!(Algorithm::from_tag(b"MD5"), None);
        assert_eq!(Algorithm::from_tag(b"sha256"), None);
    }

    #[test]
    fn value_enum_names_match_cli_names() {
        use clap::ValueEnum;
        let names: Vec<_> = Algorithm::value_variants()
            .iter()
            .filter_map(|v| v.to_possible_value())
            .map(|v| v.get_name().to_string())
            .collect();
        assert_eq!(names, vec!["sha256", "blake3", "xxh3"]);
    }

    #[test]
    fn sha256_known_vectors() {
        assert_eq!(
            Algorithm::Sha256.hash_reader(&b""[..]).unwrap(),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            Algorithm::Sha256.hash_reader(&b"abc"[..]).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );

        let large: Vec<u8> = (0..(200 * 1024)).map(|i| (i % 251) as u8).collect();
        let expected = format_hash(Sha256::digest(&large).into());
        let file = TempFile::new("sha256_large", &large);
        assert_eq!(Algorithm::Sha256.hash_reader(&large[..]).unwrap(), expected);
        assert_eq!(Algorithm::Sha256.hash_file(&file.path).unwrap(), expected);
    }

    #[test]
    fn blake3_known_vectors_and_large_mmap() {
        assert_eq!(
            Algorithm::Blake3.hash_reader(&b""[..]).unwrap(),
            "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262"
        );
        assert_eq!(
            Algorithm::Blake3.hash_reader(&b"abc"[..]).unwrap(),
            "6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85"
        );

        // > 128 KiB exercises the mmap + rayon path in hash_file_with_buf
        let large: Vec<u8> = (0..(256 * 1024 + 17)).map(|i| (i % 251) as u8).collect();
        let expected = blake3::hash(&large).to_hex().to_string();
        let file = TempFile::new("blake3_large", &large);
        assert_eq!(Algorithm::Blake3.hash_reader(&large[..]).unwrap(), expected);
        assert_eq!(Algorithm::Blake3.hash_file(&file.path).unwrap(), expected);

        // Small file (< 128 KiB) exercises streaming path in hash_file_with_buf
        let small_file = TempFile::new("blake3_small", b"abc");
        assert_eq!(
            Algorithm::Blake3.hash_file(&small_file.path).unwrap(),
            "6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85"
        );
    }

    #[test]
    fn xxh3_known_vectors() {
        assert_eq!(
            Algorithm::Xxh3.hash_reader(&b""[..]).unwrap(),
            "2d06800538d394c2"
        );
        assert_eq!(
            Algorithm::Xxh3.hash_reader(&b"abc"[..]).unwrap(),
            "78af5f94892f3950"
        );

        let large: Vec<u8> = (0..(200 * 1024)).map(|i| (i % 251) as u8).collect();
        let expected = format!("{:016x}", xxhash_rust::xxh3::xxh3_64(&large));
        let file = TempFile::new("xxh3_large", &large);
        assert_eq!(Algorithm::Xxh3.hash_reader(&large[..]).unwrap(), expected);
        assert_eq!(Algorithm::Xxh3.hash_file(&file.path).unwrap(), expected);
    }

    #[test]
    fn progress_helpers_count_bytes_for_streaming_and_blake3_mmap() {
        let tracker = ProgressTracker::default();
        let h = Algorithm::Sha256
            .hash_reader_with_progress(&b"hello world"[..], Some(&tracker))
            .unwrap();
        assert_eq!(h.len(), 64);
        assert_eq!(tracker.snapshot().bytes, 11);

        let large: Vec<u8> = (0..(200 * 1024 + 5)).map(|i| (i % 251) as u8).collect();
        let file = TempFile::new("blake3_progress_mmap", &large);
        let b3_tracker = ProgressTracker::default();
        let mut buf = vec![0u8; READ_BUFFER];
        let b3_hash = Algorithm::Blake3
            .hash_file_with_progress(&file.path, &mut buf, Some(&b3_tracker))
            .unwrap();
        assert_eq!(b3_hash, blake3::hash(&large).to_hex().to_string());
        assert_eq!(b3_tracker.snapshot().bytes, large.len() as u64);
    }
}
