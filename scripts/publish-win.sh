#!/usr/bin/env bash
# Publish the signed Windows update feed (`appcast-win.json`) and zip signature to an existing
# GitHub release after the Windows build has uploaded `Emblem-<version>-win-x64.zip` and
# `SHA256SUMS-win.txt`.
#
# Run by the owner on macOS (signing is human-only; the script never stores or logs the key
# password — `minisign -S` prompts for it interactively).
#
# Usage:
#   scripts/publish-win.sh <version> <minisign-secret-key-path> [notes-text]
#
# Example:
#   scripts/publish-win.sh 0.1.5 ~/Secure/emblem-update.key "Windows automatic updates."
set -euo pipefail

if [[ $# -lt 2 || $# -gt 3 ]]; then
  echo "Usage: $0 <version> <minisign-secret-key-path> [notes]" >&2
  exit 2
fi

VERSION="$1"
KEY_FILE="$2"
NOTES="${3:-Emblem ${VERSION} for Windows.}"
REPO="KJ-AIML/emblem"
TAG="v${VERSION}"
ZIP_NAME="Emblem-${VERSION}-win-x64.zip"
SUMS_NAME="SHA256SUMS-win.txt"
MIN_OS="10.0.19045"

if [[ ! "$VERSION" =~ ^([0-9]+)\.([0-9]+)\.([0-9]+)$ ]]; then
  echo "Version must be a.b.c (digits only), got: $VERSION" >&2
  exit 2
fi
MAJOR="${BASH_REMATCH[1]}"
MINOR="${BASH_REMATCH[2]}"
PATCH="${BASH_REMATCH[3]}"
if (( MAJOR >= 1000 || MINOR >= 1000 || PATCH >= 1000 )); then
  echo "Each version part must be under 1000, got: $VERSION" >&2
  exit 2
fi
BUILD=$(( MAJOR * 1000000 + MINOR * 1000 + PATCH ))

if [[ ! -f "$KEY_FILE" ]]; then
  echo "Secret key not found: $KEY_FILE" >&2
  exit 2
fi

for cmd in gh minisign shasum python3; do
  if ! command -v "$cmd" >/dev/null 2>&1; then
    echo "Required tool missing: $cmd" >&2
    exit 2
  fi
done

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
UPDATES_RS="$ROOT_DIR/crates/emblem-blueprint/src/updates.rs"
UPDATE_KEY="$(python3 - "$UPDATES_RS" <<'PY'
import re, sys
text = open(sys.argv[1], encoding="utf-8").read()
m = re.search(r'pub const UPDATE_KEY:\s*&str\s*=\s*"([^"]+)"', text)
if not m:
    sys.exit("Could not read UPDATE_KEY from updates.rs")
print(m.group(1))
PY
)"

WORK="$(mktemp -d "${TMPDIR:-/tmp}/emblem-publish-win.XXXXXX")"
trap 'rm -rf "$WORK"' EXIT

echo "1. Downloading ${ZIP_NAME} and ${SUMS_NAME} from ${REPO} release ${TAG}..."
gh release download "$TAG" \
  --repo "$REPO" \
  --dir "$WORK" \
  --pattern "$ZIP_NAME" \
  --pattern "$SUMS_NAME"

if [[ ! -f "$WORK/$ZIP_NAME" || ! -f "$WORK/$SUMS_NAME" ]]; then
  echo "Missing ${ZIP_NAME} or ${SUMS_NAME} on release ${TAG}." >&2
  exit 1
fi

echo "2. Verifying SHA-256 against ${SUMS_NAME}..."
ACTUAL_SHA="$(shasum -a 256 "$WORK/$ZIP_NAME" | awk '{print tolower($1)}')"
EXPECTED_SHA="$(python3 - "$WORK/$SUMS_NAME" "$ZIP_NAME" <<'PY'
import sys
sums_path, zip_name = sys.argv[1], sys.argv[2]
for line in open(sums_path, encoding="utf-8"):
    parts = line.strip().split()
    if len(parts) >= 2 and parts[-1].lstrip("*").endswith(zip_name):
        print(parts[0].lower())
        sys.exit(0)
sys.exit(f"{zip_name} not found in {sums_path}")
PY
)"
if [[ "$ACTUAL_SHA" != "$EXPECTED_SHA" ]]; then
  echo "SHA-256 mismatch for ${ZIP_NAME}!" >&2
  echo "  expected: $EXPECTED_SHA" >&2
  echo "  actual:   $ACTUAL_SHA" >&2
  exit 1
fi
echo "   SHA-256 ok: $ACTUAL_SHA"

echo "3. Writing appcast-win.json (version ${VERSION}, build ${BUILD})..."
ASSET_URL="https://github.com/${REPO}/releases/download/${TAG}/${ZIP_NAME}"
python3 - "$WORK/appcast-win.json" "$VERSION" "$BUILD" "$ASSET_URL" "$ACTUAL_SHA" "$MIN_OS" "$NOTES" <<'PY'
import json, sys
out, version, build, url, sha, min_os, notes = sys.argv[1:8]
doc = {
    "version": version,
    "build": int(build),
    "url": url,
    "sha256": sha,
    "min_os": min_os,
    "notes": notes,
}
with open(out, "w", encoding="utf-8", newline="\n") as f:
    json.dump(doc, f, indent=2, ensure_ascii=False)
    f.write("\n")
PY

echo "4. Signing ${ZIP_NAME} and appcast-win.json (minisign -S, never -l)..."
minisign -S -s "$KEY_FILE" -m "$WORK/$ZIP_NAME"
minisign -S -s "$KEY_FILE" -m "$WORK/appcast-win.json"

echo "5. Verifying both signatures against UPDATE_KEY..."
minisign -V -P "$UPDATE_KEY" -m "$WORK/$ZIP_NAME"
minisign -V -P "$UPDATE_KEY" -m "$WORK/appcast-win.json"

echo "6. Uploading ${ZIP_NAME}.minisig, then appcast-win.json + appcast-win.json.minisig to ${TAG}..."
gh release upload "$TAG" "$WORK/${ZIP_NAME}.minisig" --repo "$REPO" --clobber
gh release upload "$TAG" "$WORK/appcast-win.json" "$WORK/appcast-win.json.minisig" --repo "$REPO" --clobber

echo "Done. Windows release ${TAG} (build ${BUILD}) is signed and published."
