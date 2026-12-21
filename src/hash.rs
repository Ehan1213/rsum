use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{self, BufRead, BufReader},
    path::{Path, PathBuf},
};

const READ_BUFFER: usize = 65536;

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

fn format_hash(hex: [u8; 32]) -> String {
    let mut hashed_string = String::new();
    for b in hex.iter() {
        hashed_string.push_str(&format!("{:02x}", b));
    }
    hashed_string
}

pub fn hash_file(path: &Path) -> Result<String, io::Error> {
    let file = File::open(path)?;

    let reader = BufReader::with_capacity(READ_BUFFER, file);

    let hex = get_hex(reader)?;

    let hashed_string = format_hash(hex);

    Ok(hashed_string)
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
}
