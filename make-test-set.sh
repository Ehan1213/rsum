#!/usr/bin/env bash
# Rebuild the hash-cli benchmark corpus.
# Usage: ./make-corpus.sh [DEST]     (default: ~/bench-corpus)
# Sets that already exist are skipped; delete one to rebuild it.
set -euo pipefail

DEST=${1:-$HOME/bench-corpus}
LINUX_TAG=v7.4
CARGO_BEFORE="2026-12-21 10:00"   # mixed = cargo master as of this time (version 0.103.0)

# Repeatable pseudo-random bytes: same seed -> same bytes -> same hashes on every machine.
# "|| true" stops pipefail from aborting when head closes the pipe early.
prng() { { openssl enc -aes-256-ctr -nosalt -pbkdf2 -pass "pass:$1" </dev/zero 2>/dev/null || true; } | head -c "$2"; }

case $DEST in /mnt/*) echo "WARN: $DEST is on the Windows filesystem; WSL I/O there is slow and skews benchmarks" >&2;; esac
mkdir -p "$DEST"; cd "$DEST"

# 1. huge.bin: a single 4 GiB file
if [ ! -f huge.bin ]; then
  echo ">> huge.bin (4 GiB)"
  prng huge 4G > huge.bin.tmp && mv huge.bin.tmp huge.bin
fi

# 2. tiny: Linux kernel source tree (lots of small files)
if [ ! -d tiny ]; then
  echo ">> tiny (linux $LINUX_TAG)"
  rm -rf tiny.tmp
  git clone --quiet --depth 1 --branch "$LINUX_TAG" https://github.com/torvalds/linux.git tiny.tmp
  rm -rf tiny.tmp/.git && mv tiny.tmp tiny
fi

# 3. mixed: cargo source tree plus 20 x 50 MiB binary assets
if [ ! -d mixed ]; then
  echo ">> mixed (cargo @ $CARGO_BEFORE + 1000 MiB of assets)"
  rm -rf mixed.tmp
  git clone --quiet --shallow-since="2026-12-01" https://github.com/rust-lang/cargo.git mixed.tmp
  rev=$(git -C mixed.tmp rev-list -1 --before="$CARGO_BEFORE" HEAD)
  git -C mixed.tmp checkout --quiet "$rev"
  echo "   cargo commit: $rev"
  rm -rf mixed.tmp/.git
  mkdir -p mixed.tmp/assets
  for i in $(seq 1 20); do prng "blob$i" 50M > "mixed.tmp/assets/blob$i.bin"; done
  mv mixed.tmp mixed
fi

# Check the shape against the reference corpus
echo ">> shape check"
for s in tiny mixed; do
  printf '   %-6s files=%-6s dirs=%-5s symlinks=%s\n' "$s" \
    "$(find "$s" -type f | wc -l)" "$(find "$s" -type d | wc -l)" "$(find "$s" -type l | wc -l)"
done
echo "   ref:   tiny files=97350 dirs=6337 symlinks=106 | mixed files=3007 dirs=1653 symlinks=123"
du -sh huge.bin tiny mixed