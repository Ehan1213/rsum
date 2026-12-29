#!/usr/bin/env bash
# Bump Cargo.toml version, update Cargo.lock, open editor for the release commit,
# and create an annotated git tag (vX.Y.Z).
#
# Usage:
#   ./release.sh patch|minor|major|<version>
#   ./release.sh 0.2.1
#   ./release.sh v0.3.0-rc.1
#   ./release.sh --dry-run patch
set -euo pipefail

DRY_RUN=0
TARGET=""

for arg in "$@"; do
  case "$arg" in
    --dry-run|-n)
      DRY_RUN=1
      ;;
    -h|--help)
      sed -n '2,9p' "$0" | sed 's/^# \?//'
      exit 0
      ;;
    *)
      if [ -n "$TARGET" ]; then
        echo "error: unexpected argument: $arg" >&2
        echo "usage: $0 [--dry-run] patch|minor|major|<version>" >&2
        exit 1
      fi
      TARGET="$arg"
      ;;
  esac
done

if [ -z "$TARGET" ]; then
  echo "usage: $0 [--dry-run] patch|minor|major|<version>" >&2
  exit 1
fi

REPO_ROOT=$(git rev-parse --show-toplevel)
cd "$REPO_ROOT"

if [ ! -f Cargo.toml ]; then
  echo "error: Cargo.toml not found in $REPO_ROOT" >&2
  exit 1
fi

# Ensure working tree is clean (unless doing a dry run)
if [ "$DRY_RUN" -eq 0 ] && [ -n "$(git status --porcelain)" ]; then
  echo "error: working tree is not clean. Commit or stash your changes first." >&2
  exit 1
fi

# Extract current version from the [package] section of Cargo.toml
CURRENT=$(awk '
  /^\[package\]/ { in_pkg = 1; next }
  /^\[/ { in_pkg = 0 }
  in_pkg && /^version[[:space:]]*=/ {
    sub(/^[^"]*"/, "")
    sub(/".*$/, "")
    print
    exit
  }
' Cargo.toml)

if [ -z "$CURRENT" ]; then
  echo "error: could not read current version from [package] in Cargo.toml" >&2
  exit 1
fi

# Compute new version
case "$TARGET" in
  patch|minor|major)
    if [[ ! "$CURRENT" =~ ^([0-9]+)\.([0-9]+)\.([0-9]+) ]]; then
      echo "error: current version '$CURRENT' is not valid semver (expected X.Y.Z)" >&2
      exit 1
    fi
    MAJOR="${BASH_REMATCH[1]}"
    MINOR="${BASH_REMATCH[2]}"
    PATCH="${BASH_REMATCH[3]}"
    case "$TARGET" in
      major) NEW_VERSION="$((MAJOR + 1)).0.0" ;;
      minor) NEW_VERSION="${MAJOR}.$((MINOR + 1)).0" ;;
      patch) NEW_VERSION="${MAJOR}.${MINOR}.$((PATCH + 1))" ;;
    esac
    ;;
  *)
    NEW_VERSION="${TARGET#v}"
    if [[ ! "$NEW_VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+([+-][0-9A-Za-z.-]+)?$ ]]; then
      echo "error: invalid semver version '$TARGET' (expected X.Y.Z or vX.Y.Z)" >&2
      exit 1
    fi
    ;;
esac

TAG="v${NEW_VERSION}"

if [ "$NEW_VERSION" = "$CURRENT" ]; then
  echo "error: new version ($NEW_VERSION) is the same as current version" >&2
  exit 1
fi

if git rev-parse "$TAG" >/dev/null 2>&1; then
  echo "error: git tag '$TAG' already exists" >&2
  exit 1
fi

echo "Bumping version: $CURRENT -> $NEW_VERSION (tag: $TAG)"

if [ "$DRY_RUN" -eq 1 ]; then
  echo "[dry-run] Would update Cargo.toml, refresh Cargo.lock, open editor for commit message, and tag $TAG."
  exit 0
fi

# Update only the version line inside [package]
awk -v new_ver="$NEW_VERSION" '
  /^\[package\]/ { in_pkg = 1; print; next }
  /^\[/ { in_pkg = 0 }
  in_pkg && !done && /^version[[:space:]]*=/ {
    sub(/"[^"]*"/, "\"" new_ver "\"")
    done = 1
  }
  { print }
' Cargo.toml > Cargo.toml.tmp && mv Cargo.toml.tmp Cargo.toml

# Roll back Cargo.toml / Cargo.lock if anything fails or the commit is aborted
rollback() {
  echo "Aborting release; restoring Cargo.toml and Cargo.lock..." >&2
  git reset -q HEAD -- Cargo.toml Cargo.lock 2>/dev/null || true
  git checkout -q -- Cargo.toml Cargo.lock 2>/dev/null || true
}
trap rollback ERR

# Refresh Cargo.lock with the new package version
if command -v cargo >/dev/null 2>&1; then
  cargo update --workspace --offline >/dev/null 2>&1 || cargo update --workspace >/dev/null
elif [ -x "$HOME/.cargo/bin/cargo" ]; then
  "$HOME/.cargo/bin/cargo" update --workspace --offline >/dev/null 2>&1 || "$HOME/.cargo/bin/cargo" update --workspace >/dev/null
else
  echo "warning: cargo not found; Cargo.lock was not refreshed" >&2
fi

git add Cargo.toml
if git diff --name-only -- Cargo.lock | grep -q .; then
  git add Cargo.lock
fi

# Open editor with pre-filled conventional commit message
if ! git commit -e -m "chore: release ${TAG}"; then
  rollback
  trap - ERR
  exit 1
fi

trap - ERR

git tag -a "$TAG" -m "Release ${TAG}"

echo ""
echo "Created commit and tag ${TAG}."
echo "Push when ready:"
echo "  git push && git push origin ${TAG}"
