//! Zero-dependency, deterministic Merkle-style directory tree manifest builder.
//!
//! Produces a canonical, domain-separated, length-prefixed binary representation
//! of `(relative_path, digest_hex)` pairs suitable for feeding into any streaming
//! cryptographic hash function.

use std::ffi::OsStr;
use std::path::{Component, Path};

/// Domain separator header prefixed to every v1 tree manifest.
const TREE_MANIFEST_HEADER: &[u8] = b"rsum-tree-v1\0";

/// A single file entry in a directory tree manifest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TreeEntry {
    /// Canonical relative path bytes with `/` separators.
    pub rel_path: Vec<u8>,
    /// Hex-encoded content digest of the file.
    pub digest_hex: String,
}

/// Normalizes `full` relative to `root` into canonical `/`-separated path bytes.
///
/// - Strips `root` from `full` (ignoring redundant `.` components), falling back
///   to `full` if `root` is not a prefix.
/// - Joins remaining path components with `/` (`b'/'`) so output is canonical
///   and OS-independent (no `\` vs `/` differences, no leading `./`).
/// - Preserves raw Unix path bytes losslessly via `OsStrExt::as_bytes()` on Unix.
pub fn normalize_rel_path(root: &Path, full: &Path) -> Vec<u8> {
    let root_comps: Vec<Component<'_>> = root
        .components()
        .filter(|c| !matches!(c, Component::CurDir))
        .collect();
    let full_comps: Vec<Component<'_>> = full
        .components()
        .filter(|c| !matches!(c, Component::CurDir))
        .collect();

    let rel_comps = full_comps
        .strip_prefix(root_comps.as_slice())
        .unwrap_or(full_comps.as_slice());

    let mut out = Vec::new();
    for comp in rel_comps {
        match comp {
            Component::Prefix(prefix) => {
                if !out.is_empty() && !out.ends_with(b"/") {
                    out.push(b'/');
                }
                push_os_str(&mut out, prefix.as_os_str());
            }
            Component::RootDir => {
                if !out.ends_with(b"/") {
                    out.push(b'/');
                }
            }
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.is_empty() && !out.ends_with(b"/") {
                    out.push(b'/');
                }
                out.extend_from_slice(b"..");
            }
            Component::Normal(part) => {
                if !out.is_empty() && !out.ends_with(b"/") {
                    out.push(b'/');
                }
                push_os_str(&mut out, part);
            }
        }
    }

    out
}

#[cfg(unix)]
fn push_os_str(out: &mut Vec<u8>, s: &OsStr) {
    use std::os::unix::ffi::OsStrExt;
    out.extend_from_slice(s.as_bytes());
}

#[cfg(not(unix))]
fn push_os_str(out: &mut Vec<u8>, s: &OsStr) {
    out.extend_from_slice(s.to_string_lossy().as_bytes());
}

/// Sorts `entries` deterministically and streams the canonical binary tree
/// manifest into `feed`.
///
/// Entries are sorted in byte order by `rel_path`, with `digest_hex` as a
/// tiebreaker. The emitted wire format is:
///
/// - Header: `b"rsum-tree-v1\0"`
/// - Entry count: `(entries.len() as u64).to_le_bytes()`
/// - For each sorted entry:
///   - `(entry.rel_path.len() as u64).to_le_bytes()`
///   - `&entry.rel_path`
///   - `b"\0"`
///   - `(entry.digest_hex.len() as u64).to_le_bytes()`
///   - `entry.digest_hex.as_bytes()`
///   - `b"\n"`
pub fn feed_tree_manifest<F: FnMut(&[u8])>(entries: &mut [TreeEntry], mut feed: F) {
    entries.sort_unstable_by(|a, b| {
        a.rel_path
            .cmp(&b.rel_path)
            .then_with(|| a.digest_hex.cmp(&b.digest_hex))
    });

    feed(TREE_MANIFEST_HEADER);
    feed(&(entries.len() as u64).to_le_bytes());

    for entry in entries.iter() {
        feed(&(entry.rel_path.len() as u64).to_le_bytes());
        feed(&entry.rel_path);
        feed(b"\0");
        feed(&(entry.digest_hex.len() as u64).to_le_bytes());
        feed(entry.digest_hex.as_bytes());
        feed(b"\n");
    }
}

/// Sorts `entries` deterministically and builds the canonical binary tree
/// manifest in memory using [`feed_tree_manifest`].
pub fn build_tree_manifest(entries: &mut [TreeEntry]) -> Vec<u8> {
    let estimated_cap = TREE_MANIFEST_HEADER.len()
        + std::mem::size_of::<u64>()
        + entries
            .iter()
            .map(|e| {
                std::mem::size_of::<u64>()
                    + e.rel_path.len()
                    + 1
                    + std::mem::size_of::<u64>()
                    + e.digest_hex.len()
                    + 1
            })
            .sum::<usize>();

    let mut out = Vec::with_capacity(estimated_cap);
    feed_tree_manifest(entries, |chunk| out.extend_from_slice(chunk));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(path: &[u8], digest: &str) -> TreeEntry {
        TreeEntry {
            rel_path: path.to_vec(),
            digest_hex: digest.to_string(),
        }
    }

    #[test]
    fn order_independence() {
        let mut order_a = vec![
            entry(b"dir/z.txt", "1111"),
            entry(b"a.txt", "2222"),
            entry(b"dir/a.txt", "3333"),
            entry(b"dup.txt", "ffff"),
            entry(b"dup.txt", "0000"),
        ];
        let mut order_b = vec![
            entry(b"dup.txt", "0000"),
            entry(b"dir/a.txt", "3333"),
            entry(b"dup.txt", "ffff"),
            entry(b"a.txt", "2222"),
            entry(b"dir/z.txt", "1111"),
        ];
        let mut order_c = vec![
            entry(b"a.txt", "2222"),
            entry(b"dir/a.txt", "3333"),
            entry(b"dir/z.txt", "1111"),
            entry(b"dup.txt", "0000"),
            entry(b"dup.txt", "ffff"),
        ];

        let manifest_a = build_tree_manifest(&mut order_a);
        let manifest_b = build_tree_manifest(&mut order_b);
        let manifest_c = build_tree_manifest(&mut order_c);

        assert_eq!(manifest_a, manifest_b);
        assert_eq!(manifest_b, manifest_c);

        let mut streamed = Vec::new();
        let mut order_d = vec![
            entry(b"dup.txt", "ffff"),
            entry(b"dir/z.txt", "1111"),
            entry(b"a.txt", "2222"),
            entry(b"dup.txt", "0000"),
            entry(b"dir/a.txt", "3333"),
        ];
        feed_tree_manifest(&mut order_d, |chunk| streamed.extend_from_slice(chunk));
        assert_eq!(streamed, manifest_a);
    }

    #[test]
    fn path_normalization() {
        assert_eq!(
            normalize_rel_path(Path::new("root"), Path::new("root/a/b.txt")),
            b"a/b.txt"
        );
        assert_eq!(
            normalize_rel_path(Path::new("./root"), Path::new("./root/a/b.txt")),
            b"a/b.txt"
        );
        assert_eq!(
            normalize_rel_path(Path::new("root"), Path::new("./root/a/b.txt")),
            b"a/b.txt"
        );
        assert_eq!(
            normalize_rel_path(Path::new("./root"), Path::new("root/a/b.txt")),
            b"a/b.txt"
        );
        assert_eq!(
            normalize_rel_path(Path::new("."), Path::new("./a/b.txt")),
            b"a/b.txt"
        );
        assert_eq!(
            normalize_rel_path(Path::new("root/"), Path::new("root/./a//b.txt")),
            b"a/b.txt"
        );
        assert_eq!(
            normalize_rel_path(Path::new("other"), Path::new("./a/b.txt")),
            b"a/b.txt"
        );
        assert_eq!(
            normalize_rel_path(Path::new("/other"), Path::new("/abs/a/b.txt")),
            b"/abs/a/b.txt"
        );
        assert_eq!(
            normalize_rel_path(Path::new("root"), Path::new("root2/a.txt")),
            b"root2/a.txt"
        );
    }

    #[cfg(unix)]
    #[test]
    fn path_normalization_preserves_raw_unix_bytes() {
        use std::os::unix::ffi::OsStrExt;

        let root = Path::new("root");
        let full = Path::new(OsStr::from_bytes(b"./root/sub/non\xffutf8\xfe.bin"));
        assert_eq!(normalize_rel_path(root, full), b"sub/non\xffutf8\xfe.bin");
    }

    #[test]
    fn sensitivity_to_rename_move_content_and_empty() {
        let empty = build_tree_manifest(&mut []);
        let mut expected_empty = Vec::new();
        expected_empty.extend_from_slice(b"rsum-tree-v1\0");
        expected_empty.extend_from_slice(&0u64.to_le_bytes());
        assert_eq!(empty, expected_empty);

        let base = build_tree_manifest(&mut [entry(b"dir1/file.txt", "deadbeef")]);
        let renamed = build_tree_manifest(&mut [entry(b"dir1/other.txt", "deadbeef")]);
        let moved = build_tree_manifest(&mut [entry(b"dir2/file.txt", "deadbeef")]);
        let modified = build_tree_manifest(&mut [entry(b"dir1/file.txt", "cafebabe")]);

        assert_ne!(base, empty);
        assert_ne!(base, renamed);
        assert_ne!(base, moved);
        assert_ne!(base, modified);
        assert_ne!(renamed, moved);
        assert_ne!(renamed, modified);
        assert_ne!(moved, modified);
    }

    #[test]
    fn non_collision_ambiguous_boundary_splits() {
        let split_a = build_tree_manifest(&mut [entry(b"a", "bc")]);
        let split_b = build_tree_manifest(&mut [entry(b"ab", "c")]);
        assert_ne!(split_a, split_b);

        // Even embedding field delimiters and encoded lengths inside a path cannot
        // collide with a multi-entry manifest.
        let forged_single = build_tree_manifest(&mut [entry(b"a\0\x02\0\0\0\0\0\0\0bc\n", "d")]);
        let two_entries = build_tree_manifest(&mut [entry(b"a", "bc"), entry(b"x", "d")]);
        assert_ne!(forged_single, two_entries);
    }

    #[test]
    fn wire_format_matches_specification() {
        let manifest = build_tree_manifest(&mut [entry(b"a/b.txt", "abcd")]);
        let mut expected = Vec::new();
        expected.extend_from_slice(b"rsum-tree-v1\0");
        expected.extend_from_slice(&1u64.to_le_bytes());
        expected.extend_from_slice(&7u64.to_le_bytes());
        expected.extend_from_slice(b"a/b.txt");
        expected.extend_from_slice(b"\0");
        expected.extend_from_slice(&4u64.to_le_bytes());
        expected.extend_from_slice(b"abcd");
        expected.extend_from_slice(b"\n");
        assert_eq!(manifest, expected);
    }
}
