#!/usr/bin/env bash
# Usage: ./bench.sh            -> correctness check + everything
#        MINE_ONLY=1 ./bench.sh -> correctness check + only hash-cli (fast loop while you iterate)
set -euo pipefail
cd ~/personal-projects/c-stuff/hashcli/rust

C=~/bench-corpus
OUT=results/$(date +%F_%H%M); mkdir -p "$OUT"
ME=$PWD/target/release/hash-cli
MINE_ONLY="${MINE_ONLY:-}"
SETS=(huge.bin tiny mixed)
export LC_ALL=C   # byte-order sort, so both sides sort the same way

# Compare hash-cli against sha256sum on one tree. Sorted, because parallel runs won't keep order.
check_correctness() {
    local tree=$1 ours theirs
    ours=$(mktemp); theirs=$(mktemp)
    "$ME" "$tree" | sort > "$ours"
    find "$tree" -type f -print0 | xargs -0 -r sha256sum | sort > "$theirs"
    if diff -u "$theirs" "$ours"; then
        echo "PASS $tree: $(wc -l < "$ours") files match sha256sum"
        rm -f "$ours" "$theirs"
    else
        echo "FAIL $tree: hash-cli output differs from sha256sum" >&2
        rm -f "$ours" "$theirs"
        return 1
    fi
}

cargo build --release

# Correctness first: no point timing a tool that gives wrong answers
for set in "${SETS[@]}"; do
  check_correctness "$C/$set"
done

# Ask for sudo once, then keep it alive so the cold runs never stall on a hidden prompt
sudo -v
while true; do sudo -n true; sleep 60; done 2>/dev/null &
KEEPALIVE=$!
trap 'kill $KEEPALIVE' EXIT

for set in "${SETS[@]}"; do
  T=$C/$set
  MINE="$ME $T"   # hash-cli walks directories itself, so no per-file find -exec

  for mode in warm cold; do
    if [ $mode = cold ]; then
      PREP="sync; echo 3 | sudo tee /proc/sys/vm/drop_caches >/dev/null"; EXTRA="--warmup 0 --runs 3"
    else
      PREP="true"; EXTRA="--warmup 1 --min-runs 3 --max-runs 10"
    fi
    CMDS=(-n hash-cli "$MINE")
    [ -z "$MINE_ONLY" ] && CMDS+=(
      -n sha256sum  "find $T -type f -exec sha256sum {} +"
      -n "xargs -P" "find $T -type f -print0 | xargs -0 -P$(nproc) -n64 sha256sum"
      -n b3sum      "find $T -type f -print0 | xargs -0 b3sum"
      -n hashit     "hashit $T"
      -n rgh "$HOME/.cargo/bin/rgh digest file -a sha256 --recursive --threads auto --no-progress $T"
    )
    hyperfine --metrics time_wall_clock:s,memory_peak_resident:MiB --shell=default $EXTRA --prepare "$PREP" \
      --export-markdown "$OUT/$set-$mode.md" \
      --export-json     "$OUT/$set-$mode.json" \
      "${CMDS[@]}"
  done
done
echo "Results in $PWD/$OUT"