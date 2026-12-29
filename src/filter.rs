use std::fs;
use std::io;
use std::path::Path;
#[cfg(not(unix))]
use std::path::PathBuf;
use std::sync::Arc;

/// A compiled single token in a [`GlobPattern`].
#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    /// Matches an exact character.
    Literal(char),
    /// `?`: matches any single character except `/`.
    AnyChar,
    /// `*`: matches zero or more characters except `/`.
    AnySeq,
    /// `**`: matches zero or more characters including `/`.
    DoubleStar,
    /// `**/` at the start of a pattern or immediately after `/`:
    /// matches zero or more complete path segments.
    DoubleStarSlash,
    /// `[...]`: matches a single non-`/` character against inclusive char ranges.
    CharClass {
        negated: bool,
        ranges: Vec<(char, char)>,
    },
}

/// Pure-Rust glob pattern matcher supporting `*`, `**`, `**/`, `?`, and `[...]` classes.
///
/// - If the pattern (after stripping an optional trailing `/`) contains `/`, it matches
///   against the full normalized relative path (a leading `/` anchors to the root).
/// - Otherwise, it matches against the path's basename (final component).
/// - A trailing `/` marks the pattern as directory-only when evaluated via
///   [`GlobPattern::matches_entry`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GlobPattern {
    raw: String,
    tokens: Vec<Token>,
    match_full_path: bool,
    dir_only: bool,
}

impl GlobPattern {
    /// Compiles a glob pattern string.
    pub fn new(pattern: &str) -> Self {
        let raw = pattern.to_owned();
        let (trimmed, dir_only) = strip_trailing_unescaped_slashes(pattern);
        let match_full_path = contains_unescaped_slash(trimmed);
        let body = trimmed.strip_prefix('/').unwrap_or(trimmed);
        let tokens = tokenize_glob(body);

        Self {
            raw,
            tokens,
            match_full_path,
            dir_only,
        }
    }

    /// Returns the original pattern string.
    #[allow(dead_code)]
    pub fn as_str(&self) -> &str {
        &self.raw
    }

    /// Returns `true` if this pattern ended with `/` and therefore only targets directories.
    #[allow(dead_code)]
    pub fn is_dir_only(&self) -> bool {
        self.dir_only
    }

    /// Matches `path` against this glob pattern (ignoring any directory-only restriction).
    #[allow(dead_code)]
    pub fn matches(&self, path: &Path) -> bool {
        let norm = normalize_path(path);
        self.matches_normalized(&norm)
    }

    /// Matches `path` against this glob pattern, respecting directory-only (`pattern/`) semantics.
    #[allow(dead_code)]
    pub fn matches_entry(&self, path: &Path, is_dir: bool) -> bool {
        if self.dir_only && !is_dir {
            return false;
        }
        self.matches(path)
    }

    fn matches_normalized(&self, norm_path: &str) -> bool {
        if norm_path.is_empty() {
            return false;
        }
        let target = if self.match_full_path {
            norm_path
        } else {
            basename(norm_path)
        };
        match_tokens(&self.tokens, target)
    }

    fn matches_normalized_entry(&self, norm_path: &str, is_dir: bool) -> bool {
        if self.dir_only && !is_dir {
            return false;
        }
        self.matches_normalized(norm_path)
    }
}

/// Returns `true` if the byte at `idx` in `s` is escaped by an odd number of preceding `\`.
fn is_escaped_at(bytes: &[u8], idx: usize) -> bool {
    let mut backslashes = 0usize;
    let mut pos = idx;
    while pos > 0 && bytes[pos - 1] == b'\\' {
        backslashes += 1;
        pos -= 1;
    }
    backslashes % 2 == 1
}

/// Strips unescaped trailing `/` characters, returning `(stripped, had_trailing_slash)`.
fn strip_trailing_unescaped_slashes(pattern: &str) -> (&str, bool) {
    let bytes = pattern.as_bytes();
    let mut end = bytes.len();
    let mut had_slash = false;
    while end > 0 && bytes[end - 1] == b'/' && !is_escaped_at(bytes, end - 1) {
        had_slash = true;
        end -= 1;
    }
    (&pattern[..end], had_slash)
}

/// Checks whether `pattern` contains any unescaped `/`.
fn contains_unescaped_slash(pattern: &str) -> bool {
    let mut chars = pattern.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            let _ = chars.next();
            continue;
        }
        if c == '/' {
            return true;
        }
    }
    false
}

/// Parses a glob pattern body into [`Token`]s.
fn tokenize_glob(pattern: &str) -> Vec<Token> {
    let chars: Vec<char> = pattern.chars().collect();
    let len = chars.len();
    let mut tokens: Vec<Token> = Vec::new();
    let mut i = 0;

    while i < len {
        match chars[i] {
            '\\' => {
                if i + 1 < len {
                    tokens.push(Token::Literal(chars[i + 1]));
                    i += 2;
                } else {
                    tokens.push(Token::Literal('\\'));
                    i += 1;
                }
            }
            '*' => {
                let start = i;
                while i < len && chars[i] == '*' {
                    i += 1;
                }
                let star_count = i - start;
                if star_count >= 2 {
                    let at_segment_boundary = tokens.is_empty()
                        || matches!(
                            tokens.last(),
                            Some(Token::Literal('/') | Token::DoubleStarSlash)
                        );
                    if at_segment_boundary && i < len && chars[i] == '/' {
                        i += 1;
                        if !matches!(tokens.last(), Some(Token::DoubleStarSlash)) {
                            tokens.push(Token::DoubleStarSlash);
                        }
                    } else if !matches!(tokens.last(), Some(Token::DoubleStar)) {
                        tokens.push(Token::DoubleStar);
                    }
                } else if !matches!(tokens.last(), Some(Token::AnySeq | Token::DoubleStar)) {
                    tokens.push(Token::AnySeq);
                }
            }
            '?' => {
                tokens.push(Token::AnyChar);
                i += 1;
            }
            '[' => {
                if let Some((class_token, next_i)) = parse_char_class(&chars, i) {
                    tokens.push(class_token);
                    i = next_i;
                } else {
                    tokens.push(Token::Literal('['));
                    i += 1;
                }
            }
            c => {
                tokens.push(Token::Literal(c));
                i += 1;
            }
        }
    }

    tokens
}

/// Parses a `[...]` character class starting at `chars[start] == '['`.
/// Returns `None` if no closing `]` is found.
fn parse_char_class(chars: &[char], start: usize) -> Option<(Token, usize)> {
    let len = chars.len();
    let mut i = start + 1;
    if i >= len {
        return None;
    }

    let negated = if chars[i] == '!' || chars[i] == '^' {
        i += 1;
        true
    } else {
        false
    };

    let mut ranges: Vec<(char, char)> = Vec::new();
    let mut first = true;

    while i < len {
        if chars[i] == ']' && !first {
            return Some((Token::CharClass { negated, ranges }, i + 1));
        }
        first = false;

        let lo = if chars[i] == '\\' && i + 1 < len {
            let c = chars[i + 1];
            i += 2;
            c
        } else {
            let c = chars[i];
            i += 1;
            c
        };

        // Check for a range `lo-hi` where `-` is not immediately followed by `]`.
        if i + 1 < len && chars[i] == '-' && chars[i + 1] != ']' {
            i += 1; // consume '-'
            let hi = if chars[i] == '\\' && i + 1 < len {
                let c = chars[i + 1];
                i += 2;
                c
            } else {
                let c = chars[i];
                i += 1;
                c
            };
            if lo <= hi {
                ranges.push((lo, hi));
            }
        } else {
            ranges.push((lo, lo));
        }
    }

    None
}

fn char_class_matches(c: char, negated: bool, ranges: &[(char, char)]) -> bool {
    if c == '/' {
        return false;
    }
    let in_class = ranges.iter().any(|&(lo, hi)| c >= lo && c <= hi);
    if negated { !in_class } else { in_class }
}

/// Polynomial-time (`O(tokens * chars)`) DP matcher for compiled glob tokens.
fn match_tokens(tokens: &[Token], text: &str) -> bool {
    let chars: Vec<char> = text.chars().collect();
    let n = chars.len();
    let mut curr = vec![false; n + 1];
    let mut next = vec![false; n + 1];
    curr[0] = true;

    for token in tokens {
        next.fill(false);
        match token {
            Token::Literal(expected) => {
                for j in 0..n {
                    if curr[j] && chars[j] == *expected {
                        next[j + 1] = true;
                    }
                }
            }
            Token::AnyChar => {
                for j in 0..n {
                    if curr[j] && chars[j] != '/' {
                        next[j + 1] = true;
                    }
                }
            }
            Token::CharClass { negated, ranges } => {
                for j in 0..n {
                    if curr[j] && char_class_matches(chars[j], *negated, ranges) {
                        next[j + 1] = true;
                    }
                }
            }
            Token::AnySeq => {
                let mut active = false;
                for j in 0..=n {
                    if curr[j] {
                        active = true;
                    }
                    if active {
                        next[j] = true;
                    }
                    if j < n && chars[j] == '/' {
                        active = false;
                    }
                }
            }
            Token::DoubleStar => {
                let mut active = false;
                for j in 0..=n {
                    if curr[j] {
                        active = true;
                    }
                    if active {
                        next[j] = true;
                    }
                }
            }
            Token::DoubleStarSlash => {
                let mut active = false;
                for j in 0..=n {
                    if curr[j] {
                        active = true;
                        next[j] = true;
                    }
                    if active && j < n && chars[j] == '/' {
                        next[j + 1] = true;
                    }
                }
            }
        }
        std::mem::swap(&mut curr, &mut next);
    }

    curr[n]
}

/// Normalizes a relative path to `/`-separated segments with no leading `./` or trailing `/`.
fn normalize_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let mut parts = Vec::new();
    for segment in raw.split(['/', '\\']) {
        if segment.is_empty() || segment == "." {
            continue;
        }
        parts.push(segment);
    }
    parts.join("/")
}

/// Returns the final `/`-delimited segment of a normalized path.
fn basename(norm_path: &str) -> &str {
    match norm_path.rfind('/') {
        Some(idx) => &norm_path[idx + 1..],
        None => norm_path,
    }
}

/// Returns `true` if `norm_path` is a `.git` directory or lies inside one.
fn is_git_dir_path(norm_path: &str, is_dir: bool) -> bool {
    if is_dir {
        norm_path.split('/').any(|seg| seg == ".git")
    } else {
        let mut iter = norm_path.rsplit('/');
        let _file_name = iter.next();
        iter.any(|seg| seg == ".git")
    }
}

/// Trims trailing unescaped spaces from a `.gitignore` line.
fn trim_trailing_unescaped_spaces(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut end = bytes.len();
    while end > 0 && bytes[end - 1] == b' ' && !is_escaped_at(bytes, end - 1) {
        end -= 1;
    }
    &line[..end]
}

#[derive(Debug, Clone)]
struct GitignoreRule {
    pattern: GlobPattern,
    negated: bool,
}

#[derive(Debug, Clone)]
struct GitignoreLayer {
    /// Normalized relative directory containing this `.gitignore` (`""` for root).
    base_dir: String,
    rules: Vec<GitignoreRule>,
}

/// Immutable, cheaply cloneable stack of `.gitignore` rules per directory level.
///
/// Each `.gitignore` file is stored in an `Arc` layer so parallel directory traversal
/// (e.g. with Rayon) can clone and extend the stack per branch without any locks.
#[derive(Debug, Clone, Default)]
pub struct GitignoreStack {
    layers: Vec<Arc<GitignoreLayer>>,
}

impl GitignoreStack {
    /// Creates an empty `.gitignore` stack.
    pub fn new() -> Self {
        Self { layers: Vec::new() }
    }

    /// Returns `true` if no `.gitignore` rule layers have been loaded.
    #[allow(dead_code)]
    pub fn is_empty(&self) -> bool {
        self.layers.is_empty()
    }

    /// Parses `.gitignore` text anchored at `base_dir` and returns a new stack with that layer appended.
    pub fn push_rules(&self, base_dir: &Path, content: &str) -> Self {
        let rules = parse_gitignore_rules(content);
        if rules.is_empty() {
            return self.clone();
        }

        let mut layers = Vec::with_capacity(self.layers.len() + 1);
        layers.extend(self.layers.iter().cloned());
        layers.push(Arc::new(GitignoreLayer {
            base_dir: normalize_path(base_dir),
            rules,
        }));
        Self { layers }
    }

    /// Loads `<dir_path>/.gitignore` (if present and readable) anchored at `rel_dir`,
    /// returning a new stack for descending into that directory.
    pub fn enter_dir(&self, dir_path: &Path, rel_dir: &Path) -> Self {
        let gitignore_path = dir_path.join(".gitignore");
        match fs::read(&gitignore_path) {
            Ok(bytes) => {
                let content = String::from_utf8_lossy(&bytes);
                self.push_rules(rel_dir, &content)
            }
            Err(_) => self.clone(),
        }
    }

    /// Returns `true` if `rel_path` (a directory if `is_dir` is `true`, otherwise a file)
    /// is ignored by the loaded `.gitignore` rules or belongs to a `.git` directory.
    #[allow(dead_code)]
    pub fn is_ignored(&self, rel_path: &Path, is_dir: bool) -> bool {
        let norm = normalize_path(rel_path);
        self.is_ignored_normalized(&norm, is_dir)
    }

    fn is_ignored_normalized(&self, norm_path: &str, is_dir: bool) -> bool {
        if norm_path.is_empty() {
            return false;
        }
        if is_git_dir_path(norm_path, is_dir) {
            return true;
        }
        if self.layers.is_empty() {
            return false;
        }

        // If any ancestor directory is ignored, everything beneath it is also ignored.
        for (slash_idx, _) in norm_path.match_indices('/') {
            let ancestor = &norm_path[..slash_idx];
            if self.eval_path(ancestor, true) {
                return true;
            }
        }

        self.eval_path(norm_path, is_dir)
    }

    fn eval_path(&self, norm_path: &str, is_dir: bool) -> bool {
        let mut ignored = false;
        for layer in &self.layers {
            let Some(sub_rel) = strip_base_dir(norm_path, &layer.base_dir) else {
                continue;
            };
            for rule in &layer.rules {
                if rule.pattern.matches_normalized_entry(sub_rel, is_dir) {
                    ignored = !rule.negated;
                }
            }
        }
        ignored
    }
}

/// Strips `base_dir` from `norm_path`, returning the non-empty relative path inside `base_dir`.
fn strip_base_dir<'a>(norm_path: &'a str, base_dir: &str) -> Option<&'a str> {
    if base_dir.is_empty() {
        return (!norm_path.is_empty()).then_some(norm_path);
    }
    norm_path
        .strip_prefix(base_dir)
        .and_then(|rest| rest.strip_prefix('/'))
        .filter(|s| !s.is_empty())
}

fn parse_gitignore_rules(content: &str) -> Vec<GitignoreRule> {
    let mut rules = Vec::new();
    for raw_line in content.lines() {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let line = trim_trailing_unescaped_spaces(line);
        if line.is_empty() || line.starts_with('#') {
            continue;
        }

        let (negated, pattern_str) = if let Some(rest) = line.strip_prefix('!') {
            (true, rest)
        } else {
            (false, line)
        };

        if pattern_str.is_empty() {
            continue;
        }

        rules.push(GitignoreRule {
            pattern: GlobPattern::new(pattern_str),
            negated,
        });
    }
    rules
}

/// Combined traversal filter controlling depth limits, symlink policy, `.gitignore`,
/// and include/exclude glob patterns.
#[derive(Debug, Clone, Default)]
pub struct WalkFilter {
    /// Maximum traversal depth (`Some(0)` = root only, `Some(1)` = direct children of root).
    pub max_depth: Option<usize>,
    /// Whether directory traversal should follow symbolic links.
    pub follow_symlinks: bool,
    /// Whether `.gitignore` rules (and automatic `.git` directory skipping) are enabled.
    pub use_gitignore: bool,
    includes: Vec<GlobPattern>,
    excludes: Vec<GlobPattern>,
}

impl WalkFilter {
    /// Constructs a new [`WalkFilter`] from include/exclude glob strings and traversal options.
    pub fn new(
        includes: &[String],
        excludes: &[String],
        max_depth: Option<usize>,
        follow_symlinks: bool,
        use_gitignore: bool,
    ) -> Self {
        Self {
            max_depth,
            follow_symlinks,
            use_gitignore,
            includes: includes.iter().map(|s| GlobPattern::new(s)).collect(),
            excludes: excludes.iter().map(|s| GlobPattern::new(s)).collect(),
        }
    }

    /// Returns `true` when no filtering, depth limits, `.gitignore`, or symlink-following rules are active.
    pub fn is_unfiltered(&self) -> bool {
        self.max_depth.is_none()
            && !self.follow_symlinks
            && !self.use_gitignore
            && self.includes.is_empty()
            && self.excludes.is_empty()
    }

    /// Returns `true` if traversal should descend into the directory at `rel_path` and `depth`.
    ///
    /// Depth `0` is the walk root itself; depth `1` is direct children of the root.
    /// Descending into a directory at `depth` visits entries at `depth + 1`, so `max_depth`
    /// allows descending only when `depth < max_depth`.
    pub fn should_descend(
        &self,
        rel_path: &Path,
        depth: usize,
        gitignore: &GitignoreStack,
    ) -> bool {
        if let Some(max) = self.max_depth
            && depth >= max
        {
            return false;
        }

        let norm = normalize_path(rel_path);
        if norm.is_empty() {
            return true;
        }

        if self.use_gitignore && gitignore.is_ignored_normalized(&norm, true) {
            return false;
        }

        if self.is_excluded(&norm, true) {
            return false;
        }

        true
    }

    /// Returns `true` if the file at `rel_path` should be included in traversal output.
    ///
    /// Exclusion rules (`.gitignore` when enabled, plus `excludes`) take precedence over `includes`.
    /// If `includes` is non-empty, at least one include pattern must match.
    pub fn should_include_file(&self, rel_path: &Path, gitignore: &GitignoreStack) -> bool {
        let norm = normalize_path(rel_path);
        if norm.is_empty() {
            return false;
        }

        if self.use_gitignore && gitignore.is_ignored_normalized(&norm, false) {
            return false;
        }

        if self.is_excluded(&norm, false) {
            return false;
        }

        if !self.includes.is_empty() {
            return self
                .includes
                .iter()
                .any(|pat| pat.matches_normalized_entry(&norm, false));
        }

        true
    }

    fn is_excluded(&self, norm_path: &str, is_dir: bool) -> bool {
        if self.excludes.is_empty() {
            return false;
        }

        for (slash_idx, _) in norm_path.match_indices('/') {
            let ancestor = &norm_path[..slash_idx];
            if self
                .excludes
                .iter()
                .any(|pat| pat.matches_normalized_entry(ancestor, true))
            {
                return true;
            }
        }

        self.excludes
            .iter()
            .any(|pat| pat.matches_normalized_entry(norm_path, is_dir))
    }
}

#[cfg(unix)]
type DirId = (u64, u64);

#[cfg(not(unix))]
type DirId = PathBuf;

#[cfg(unix)]
fn dir_id(path: &Path) -> io::Result<DirId> {
    use std::os::unix::fs::MetadataExt;
    let meta = fs::metadata(path)?;
    Ok((meta.dev(), meta.ino()))
}

#[cfg(not(unix))]
fn dir_id(path: &Path) -> io::Result<DirId> {
    fs::canonicalize(path)
}

/// Lock-free per-branch ancestor directory tracker for symlink cycle detection.
///
/// Tracks directory identities along the active recursion branch (`(dev, ino)` on Unix,
/// canonicalized `PathBuf` on non-Unix) so parallel Rayon branches can clone independently
/// without shared mutable state or locks.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AncestorSet {
    ancestors: Vec<DirId>,
}

impl AncestorSet {
    /// Creates an empty ancestor set.
    pub fn new() -> Self {
        Self {
            ancestors: Vec::new(),
        }
    }

    /// Resolves `path`'s directory identity (following symlinks) and appends it to a cloned set.
    ///
    /// - Returns `Ok(None)` if `path` matches an ancestor already on this branch (cycle detected).
    /// - Returns `Ok(Some(next))` if `path` is a new directory on this branch.
    /// - Returns `Err(e)` if resolving directory metadata fails.
    pub fn push_if_new(&self, path: &Path) -> io::Result<Option<Self>> {
        let id = dir_id(path)?;
        if self.ancestors.contains(&id) {
            return Ok(None);
        }
        let mut next = Vec::with_capacity(self.ancestors.len() + 1);
        next.extend_from_slice(&self.ancestors);
        next.push(id);
        Ok(Some(Self { ancestors: next }))
    }

    /// Returns the number of ancestors tracked on this branch.
    #[allow(dead_code)]
    pub fn len(&self) -> usize {
        self.ancestors.len()
    }

    /// Returns `true` if no ancestors are tracked yet.
    #[allow(dead_code)]
    pub fn is_empty(&self) -> bool {
        self.ancestors.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let id = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "rsum_filter_test_{}_{}_{}",
                label,
                std::process::id(),
                id
            ));
            fs::create_dir_all(&path).expect("create temp test dir");
            Self { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn glob_star_and_question_mark() {
        let pat = GlobPattern::new("*.rs");
        assert_eq!(pat.as_str(), "*.rs");
        assert!(!pat.is_dir_only());
        assert!(pat.matches(Path::new("main.rs")));
        assert!(pat.matches(Path::new("src/main.rs")));
        assert!(pat.matches(Path::new("a/b/c/lib.rs")));
        assert!(!pat.matches(Path::new("src/main.rs.bak")));
        assert!(!pat.matches(Path::new("Cargo.toml")));

        let q = GlobPattern::new("file_?.txt");
        assert!(q.matches(Path::new("file_1.txt")));
        assert!(q.matches(Path::new("dir/file_a.txt")));
        assert!(!q.matches(Path::new("file_12.txt")));
        assert!(!q.matches(Path::new("file_.txt")));

        let slash_q = GlobPattern::new("a/b?c");
        assert!(slash_q.matches(Path::new("a/bxc")));
        assert!(!slash_q.matches(Path::new("a/b/c")));
    }

    #[test]
    fn glob_double_star_variants() {
        let any_foo = GlobPattern::new("**/foo");
        assert!(any_foo.matches(Path::new("foo")));
        assert!(any_foo.matches(Path::new("a/foo")));
        assert!(any_foo.matches(Path::new("a/b/c/foo")));
        assert!(!any_foo.matches(Path::new("barfoo")));
        assert!(!any_foo.matches(Path::new("a/barfoo")));
        assert!(!any_foo.matches(Path::new("foo/bar")));

        let mid = GlobPattern::new("src/**/mod.rs");
        assert!(mid.matches(Path::new("src/mod.rs")));
        assert!(mid.matches(Path::new("src/a/mod.rs")));
        assert!(mid.matches(Path::new("src/a/b/mod.rs")));
        assert!(!mid.matches(Path::new("src/xmod.rs")));
        assert!(!mid.matches(Path::new("tests/mod.rs")));

        let under = GlobPattern::new("target/**");
        assert!(under.matches(Path::new("target/debug")));
        assert!(under.matches(Path::new("target/debug/rsum")));
        assert!(!under.matches(Path::new("target")));

        let all = GlobPattern::new("**");
        assert!(all.matches(Path::new("a")));
        assert!(all.matches(Path::new("a/b/c.txt")));
    }

    #[test]
    fn glob_char_classes() {
        let range = GlobPattern::new("[a-z][0-9].log");
        assert!(range.matches(Path::new("a0.log")));
        assert!(range.matches(Path::new("dir/z9.log")));
        assert!(!range.matches(Path::new("A0.log")));
        assert!(!range.matches(Path::new("ab.log")));

        let neg = GlobPattern::new("[!0-9]*.txt");
        assert!(neg.matches(Path::new("notes.txt")));
        assert!(!neg.matches(Path::new("1notes.txt")));

        let literal_bracket = GlobPattern::new("[]a].txt");
        assert!(literal_bracket.matches(Path::new("].txt")));
        assert!(literal_bracket.matches(Path::new("a.txt")));
        assert!(!literal_bracket.matches(Path::new("b.txt")));

        let unclosed = GlobPattern::new("[abc");
        assert!(unclosed.matches(Path::new("[abc")));
        assert!(!unclosed.matches(Path::new("a")));

        let no_slash_in_neg_class = GlobPattern::new("a/[!x]/b");
        assert!(no_slash_in_neg_class.matches(Path::new("a/y/b")));
        assert!(!no_slash_in_neg_class.matches(Path::new("a/x/b")));
    }

    #[test]
    fn glob_basename_vs_path_and_dir_only() {
        let base = GlobPattern::new("Cargo.toml");
        assert!(base.matches(Path::new("Cargo.toml")));
        assert!(base.matches(Path::new("crates/foo/Cargo.toml")));

        let anchored = GlobPattern::new("/Cargo.toml");
        assert!(anchored.matches(Path::new("Cargo.toml")));
        assert!(!anchored.matches(Path::new("crates/foo/Cargo.toml")));

        let rel = GlobPattern::new("src/*.rs");
        assert!(rel.matches(Path::new("src/main.rs")));
        assert!(rel.matches(Path::new("src\\main.rs")));
        assert!(!rel.matches(Path::new("src/nested/main.rs")));
        assert!(!rel.matches(Path::new("other/src/main.rs")));

        let dir_only = GlobPattern::new("build/");
        assert!(dir_only.is_dir_only());
        assert!(dir_only.matches_entry(Path::new("build"), true));
        assert!(dir_only.matches_entry(Path::new("sub/build"), true));
        assert!(!dir_only.matches_entry(Path::new("build"), false));
        assert!(!dir_only.matches_entry(Path::new("sub/build"), false));
    }

    #[test]
    fn gitignore_comments_negation_dir_only_and_anchored() {
        let stack = GitignoreStack::new();
        assert!(stack.is_empty());

        let stack = stack.push_rules(
            Path::new(""),
            r#"
# Comment line
   
*.log
!important.log
build/
/root_only.txt
\#literal_hash
\!literal_bang
trailing_space   
escaped_space\ 
"#,
        );
        assert!(!stack.is_empty());

        // Comments are not patterns
        assert!(!stack.is_ignored(Path::new("# Comment line"), false));

        // Negation overrides earlier match
        assert!(stack.is_ignored(Path::new("debug.log"), false));
        assert!(stack.is_ignored(Path::new("sub/debug.log"), false));
        assert!(!stack.is_ignored(Path::new("important.log"), false));
        assert!(!stack.is_ignored(Path::new("sub/important.log"), false));

        // Trailing `/` matches directories (and their contents), not regular files
        assert!(stack.is_ignored(Path::new("build"), true));
        assert!(stack.is_ignored(Path::new("sub/build"), true));
        assert!(stack.is_ignored(Path::new("build/out.o"), false));
        assert!(!stack.is_ignored(Path::new("build"), false));

        // Leading `/` anchors to the `.gitignore`'s directory
        assert!(stack.is_ignored(Path::new("root_only.txt"), false));
        assert!(!stack.is_ignored(Path::new("sub/root_only.txt"), false));

        // Escaped `#`, `!`, and spaces
        assert!(stack.is_ignored(Path::new("#literal_hash"), false));
        assert!(stack.is_ignored(Path::new("!literal_bang"), false));
        assert!(stack.is_ignored(Path::new("trailing_space"), false));
        assert!(stack.is_ignored(Path::new("escaped_space "), false));
        assert!(!stack.is_ignored(Path::new("escaped_space"), false));

        // `.git` directory is automatically skipped
        assert!(stack.is_ignored(Path::new(".git"), true));
        assert!(stack.is_ignored(Path::new("sub/.git"), true));
        assert!(stack.is_ignored(Path::new(".git/HEAD"), false));
    }

    #[test]
    fn gitignore_nested_overrides_from_disk() {
        let root = TempDir::new("nested_gitignore");
        let sub = root.path().join("sub");
        let deep = sub.join("deep");
        fs::create_dir_all(&deep).unwrap();

        fs::write(root.path().join(".gitignore"), "*.tmp\n*.log\n/top.txt\n").unwrap();
        fs::write(sub.join(".gitignore"), "!keep.log\n/only_in_sub.txt\n").unwrap();

        let root_gi = GitignoreStack::new().enter_dir(root.path(), Path::new(""));
        let sub_gi = root_gi.enter_dir(&sub, Path::new("sub"));
        let deep_gi = sub_gi.enter_dir(&deep, Path::new("sub/deep"));

        // Root rule applies everywhere
        assert!(deep_gi.is_ignored(Path::new("sub/deep/a.tmp"), false));
        assert!(sub_gi.is_ignored(Path::new("sub/a.log"), false));

        // Child `.gitignore` un-ignores `keep.log` under `sub`
        assert!(!sub_gi.is_ignored(Path::new("sub/keep.log"), false));
        assert!(!deep_gi.is_ignored(Path::new("sub/deep/keep.log"), false));
        // But `keep.log` at root is still ignored
        assert!(root_gi.is_ignored(Path::new("keep.log"), false));

        // Anchored rule in `sub/.gitignore` only matches directly under `sub`
        assert!(sub_gi.is_ignored(Path::new("sub/only_in_sub.txt"), false));
        assert!(!deep_gi.is_ignored(Path::new("sub/deep/only_in_sub.txt"), false));
        assert!(!root_gi.is_ignored(Path::new("only_in_sub.txt"), false));

        // Root anchored rule does not match inside `sub`
        assert!(root_gi.is_ignored(Path::new("top.txt"), false));
        assert!(!sub_gi.is_ignored(Path::new("sub/top.txt"), false));
    }

    #[test]
    fn walk_filter_max_depth_and_precedence() {
        let gi = GitignoreStack::new().push_rules(Path::new(""), "*.ignored\n");
        let filter = WalkFilter::new(
            &["*.rs".to_owned(), "*.toml".to_owned()],
            &["*_test.rs".to_owned(), "generated/".to_owned()],
            Some(2),
            false,
            true,
        );

        assert_eq!(filter.max_depth, Some(2));
        assert!(!filter.follow_symlinks);
        assert!(filter.use_gitignore);

        // Depth 0 (root) and 1 can descend; depth 2 cannot (its children would be depth 3)
        assert!(filter.should_descend(Path::new(""), 0, &gi));
        assert!(filter.should_descend(Path::new("src"), 1, &gi));
        assert!(!filter.should_descend(Path::new("src/sub"), 2, &gi));

        // Excluded dir and `.git` cannot descend even within max_depth
        assert!(!filter.should_descend(Path::new("generated"), 1, &gi));
        assert!(!filter.should_descend(Path::new(".git"), 1, &gi));

        // Include + exclude precedence: exclude beats include
        assert!(filter.should_include_file(Path::new("src/main.rs"), &gi));
        assert!(filter.should_include_file(Path::new("Cargo.toml"), &gi));
        assert!(!filter.should_include_file(Path::new("src/main_test.rs"), &gi));
        assert!(!filter.should_include_file(Path::new("generated/mod.rs"), &gi));
        assert!(!filter.should_include_file(Path::new("README.md"), &gi));
        assert!(!filter.should_include_file(Path::new("foo.ignored"), &gi));

        // When `use_gitignore` is false, `.gitignore` and `.git` are not skipped
        let no_gi_filter = WalkFilter::new(&[], &[], None, true, false);
        assert!(no_gi_filter.follow_symlinks);
        assert!(no_gi_filter.should_descend(Path::new(".git"), 1, &gi));
        assert!(no_gi_filter.should_include_file(Path::new("foo.ignored"), &gi));
    }

    #[cfg(unix)]
    #[test]
    fn ancestor_set_detects_unix_symlink_cycle() {
        use std::os::unix::fs::symlink;

        let root = TempDir::new("symlink_cycle");
        let sub = root.path().join("sub");
        let sibling = root.path().join("sibling");
        fs::create_dir_all(&sub).unwrap();
        fs::create_dir_all(&sibling).unwrap();

        let loop_to_parent = sub.join("loop");
        symlink("..", &loop_to_parent).unwrap();

        let self_loop = sub.join("self_loop");
        symlink(".", &self_loop).unwrap();

        let broken_link = sub.join("dangling");
        symlink(root.path().join("does_not_exist"), &broken_link).unwrap();

        let set0 = AncestorSet::new();
        assert!(set0.is_empty());
        assert_eq!(set0.len(), 0);

        let set1 = set0.push_if_new(root.path()).unwrap().expect("root is new");
        assert_eq!(set1.len(), 1);
        assert!(!set1.is_empty());

        let set2 = set1.push_if_new(&sub).unwrap().expect("sub is new");
        assert_eq!(set2.len(), 2);

        // `sub/loop -> ..` resolves to `root`, which is already an ancestor -> Ok(None)
        assert_eq!(set2.push_if_new(&loop_to_parent).unwrap(), None);

        // `sub/self_loop -> .` resolves to `sub`, already an ancestor -> Ok(None)
        assert_eq!(set2.push_if_new(&self_loop).unwrap(), None);

        // A sibling directory on another branch is NOT a cycle
        let sibling_set = set1.push_if_new(&sibling).unwrap().expect("sibling is new");
        assert_eq!(sibling_set.len(), 2);

        // Dangling symlink returns an I/O error
        let err = set2.push_if_new(&broken_link).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);

        // Walk simulation with cycle detection terminates cleanly without looping
        fn safe_walk(dir: &Path, ancestors: &AncestorSet, visited: &mut usize) {
            let Some(next_ancestors) = ancestors.push_if_new(dir).ok().flatten() else {
                return;
            };
            *visited += 1;
            for entry in fs::read_dir(dir).unwrap().flatten() {
                let path = entry.path();
                if fs::metadata(&path).map(|m| m.is_dir()).unwrap_or(false) {
                    safe_walk(&path, &next_ancestors, visited);
                }
            }
        }

        let mut visited = 0;
        safe_walk(root.path(), &AncestorSet::new(), &mut visited);
        // Visits root, sub, sibling (3 unique directories) and skips both loops
        assert_eq!(visited, 3);
    }
}
