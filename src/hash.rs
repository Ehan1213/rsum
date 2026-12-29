use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{self, BufRead, BufReader, Read},
    path::{Path, PathBuf},
};

pub const READ_BUFFER: usize = 128 * 1024;

pub struct FileHash {
    pub path: PathBuf,
    pub hash: io::Result<String>,
}

fn get_hex<T: BufRead>(mut source: T) -> Result<[u8; 32], io::Error> {
    let mut hasher = Sha256::new();

    loop {
        let buffer = &source.fill_buf()?;

        let length = buffer.len();

        if length == 0 {
            break;
        }

        hasher.update(buffer);

        source.consume(length);
    }
    let hash: sha2::digest::Output<sha2::Sha256> = hasher.finalize();
    Ok(hash.into())
}

pub(crate) fn format_hash(hex: [u8; 32]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut hashed_string = String::with_capacity(64);
    for b in hex {
        hashed_string.push(HEX[(b >> 4) as usize] as char);
        hashed_string.push(HEX[(b & 0x0f) as usize] as char);
    }
    hashed_string
}

#[allow(dead_code)]
pub fn hash_reader<R: Read>(reader: R) -> Result<String, io::Error> {
    let reader = BufReader::with_capacity(READ_BUFFER, reader);
    let hex = get_hex(reader)?;
    Ok(format_hash(hex))
}

#[allow(dead_code)]
pub fn hash_file(path: &Path) -> Result<String, io::Error> {
    let file = File::open(path)?;
    hash_reader(file)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn format_zeros() {
        assert_eq!(
            format_hash([0u8; 32]),
            "0000000000000000000000000000000000000000000000000000000000000000"
        )
    }
    #[test]
    fn abc_hash() {
        let slice = &b"abc"[..];
        let hex = get_hex(slice).unwrap();
        assert_eq!(
            format_hash(hex),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        )
    }
    #[test]
    fn null_hash() {
        let slice = &b""[..];
        let hex = get_hex(slice).unwrap();
        assert_eq!(
            format_hash(hex),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        )
    }
}
