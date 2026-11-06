#!/usr/bin/env bash
# Keeps the generated dependency section of THIRD_PARTY_NOTICES.md (the part between the
# BEGIN/END GENERATED markers) in step with the dependency list. Everything outside the markers
# is hand-kept and is never touched.
#
#   scripts/notices.sh           rewrite the section from `cargo deny list -f tsv`
#   scripts/notices.sh --check   change nothing; exit 1 and show the diff when the file is stale
#
# After adding, removing or upgrading a dependency, run `scripts/notices.sh` and commit the
# result. `scripts/ci-local.sh` and CI run `--check`. Emblem's own crates (LicenseRef-Proprietary)
# are left out, so a version bump of the workspace does not change the file.
set -euo pipefail

mode=write
case "${1:-}" in
  "") ;;
  --check) mode=check ;;
  *) echo "usage: $0 [--check]" >&2; exit 2 ;;
esac

cd "$(git rev-parse --show-toplevel)"

file=THIRD_PARTY_NOTICES.md
begin='<!-- BEGIN GENERATED: cargo deny list -->'
end='<!-- END GENERATED -->'

if [ "$(grep -cxF "$begin" "$file")" -ne 1 ] || [ "$(grep -cxF "$end" "$file")" -ne 1 ]; then
  echo "notices: $file must contain exactly one BEGIN and one END GENERATED marker line" >&2
  exit 1
fi

# One table row per third-party crate: name, version, every licence cargo-deny found for it.
rows() {
  cargo deny list -f tsv | awk -F'\t' '
    NR == 1 { for (i = 2; i <= NF; i++) head[i] = $i; next }
    {
      split($1, id, "@")
      lic = ""
      for (i = 2; i <= NF; i++) if ($i == "X") lic = lic (lic == "" ? "" : ", ") head[i]
      if (lic != "LicenseRef-Proprietary") print "| " id[1] " | " id[2] " | " lic " |"
    }' | LC_ALL=C sort
}

# Its own assignment, not inside the printf below: a command substitution nested in another
# command's arguments hides its exit status from `set -e`, so a failing `cargo deny` would
# otherwise write a header-only table and report success.
rows_out="$(rows)"
if [ -z "$rows_out" ]; then
  echo "notices: cargo deny list returned no third-party crates; refusing to write an empty table" >&2
  exit 1
fi
table="$(printf '| Crate | Version | Licences |\n| --- | --- | --- |\n%s' "$rows_out")"

out="$(mktemp)"
trap 'rm -f "$out"' EXIT
TABLE="$table" awk -v begin="$begin" -v end="$end" '
  $0 == begin { print; print ""; print ENVIRON["TABLE"]; print ""; skip = 1; next }
  $0 == end   { skip = 0 }
  !skip       { print }
' "$file" > "$out"

if [ "$mode" = write ]; then
  cat "$out" > "$file"
  echo "notices: $file regenerated" >&2
elif ! diff -u "$file" "$out" >&2; then
  echo "notices: $file is stale; run scripts/notices.sh and commit the result" >&2
  exit 1
fi
