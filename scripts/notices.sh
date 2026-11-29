#!/usr/bin/env bash
# Keeps the generated dependency section of THIRD_PARTY_NOTICES.md (the part between the
# BEGIN/END GENERATED markers) in step with the dependency list. Everything outside the markers
# is hand-kept and is never touched.
#
# A second generated section (between the "licence texts" markers) holds the full text of every
# licence file the third-party crates ship (LICENSE*, LICENCE*, COPYING*, NOTICE*, UNLICENSE*, at
# the top of the crate), each distinct text once with the crates that ship it, and a table of the
# crates that ship none (their standard texts are hand-kept in the file). The crates are the
# table's; their folders come from `cargo metadata`, which needs the sources of every locked crate
# for every platform. So generating and `--check` may download crate sources (network) the first
# time on a machine that lacks some: on a Mac that has only built for macOS, the Windows-only
# crates the table lists. Nothing is downloaded when they are all there already.
#
#   scripts/notices.sh           rewrite both sections from `cargo deny list -f tsv`
#   scripts/notices.sh --check   change nothing; exit 1 and show the diff when the file is stale
#
# After adding, removing or upgrading a dependency, run `scripts/notices.sh` and commit the
# result. `scripts/ci-local.sh` and CI run `--check`. Emblem's own crates (`emblem`, `emblem-*`, `xtask`)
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
texts_begin='<!-- BEGIN GENERATED: licence texts -->'
texts_end='<!-- END GENERATED: licence texts -->'
if [ "$(grep -cxF "$texts_begin" "$file")" -ne 1 ] || [ "$(grep -cxF "$texts_end" "$file")" -ne 1 ]; then
  echo "notices: $file must contain exactly one BEGIN and one END licence texts marker line" >&2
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
      if (id[1] !~ /^(emblem(-.*)?|xtask)$/) print "| " id[1] " | " id[2] " | " lic " |"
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

work="$(mktemp -d)"
out="$work/out.md"
# Single-file deletes in order, then the two empty folders (each step succeeds, as the trap runs
# under `set -e` too).
trap 'rm -f "${work:?}"/texts/*; rmdir "${work:?}/texts"; rm -f "${work:?}"/*; rmdir "${work:?}"' EXIT
mkdir "$work/texts"

# The licence texts. `ids`: the table's crates (`name@version`). `dirs`: `name@version`, its
# folder, its licence expression and its authors, from `cargo metadata`.
cargo deny list -f tsv | awk -F'\t' '
  NR == 1 { for (i = 2; i <= NF; i++) head[i] = $i; next }
  {
    lic = ""
    for (i = 2; i <= NF; i++) if ($i == "X") lic = lic (lic == "" ? "" : ", ") head[i]
    split($1, id, "@"); if (id[1] !~ /^(emblem(-.*)?|xtask)$/) print $1
  }' | LC_ALL=C sort > "$work/ids"
if [ ! -s "$work/ids" ]; then
  echo "notices: cargo deny list returned no third-party crates" >&2
  exit 1
fi
cargo metadata --format-version 1 --locked | jq -r '
  .packages[] | select(.source != null)
  | [.name + "@" + .version, (.manifest_path | sub("/Cargo.toml$"; "")), (.license // "none"),
     ((.authors // []) | join(", ") | if . == "" then "not named" else . end)]
  | @tsv' | LC_ALL=C sort > "$work/dirs"

# One line per licence file: its text's hash, the crate, the file's name. A text is compared with
# its line ends and trailing blanks and blank lines at either end dropped.
: > "$work/files"
: > "$work/none"
while IFS= read -r id; do
  line="$(awk -F'\t' -v id="$id" '$1 == id { print; exit }' "$work/dirs")"
  if [ -z "$line" ]; then
    echo "notices: $id is not in cargo metadata (run cargo fetch)" >&2
    exit 1
  fi
  dir="$(printf '%s' "$line" | cut -f2)"
  found=0
  while IFS= read -r path; do
    # A link that leads nowhere (a git checkout's link to a file outside the crate) is skipped.
    [ -n "$path" ] && [ -r "$path" ] || continue
    text="$work/text"
    tr -d '\r' < "$path" | sed -e 's/[[:space:]]*$//' | awk '
      NF { for (; blank > 0; blank--) print ""; print; seen = 1; next }
      seen { blank++ }' > "$text"
    [ -s "$text" ] || continue
    hash="$(shasum -a 256 < "$text" | cut -c1-64)"
    [ -f "$work/texts/$hash" ] || cp "$text" "$work/texts/$hash"
    printf '%s\t%s\t%s\n' "$hash" "$id" "$(basename "$path")" >> "$work/files"
    found=1
  done < <(find "$dir" -maxdepth 1 \( -type f -o -type l \) \
             \( -iname 'licen[cs]e*' -o -iname 'copying*' -o -iname 'notice*' -o -iname 'unlicense*' \) \
             | LC_ALL=C sort)
  if [ "$found" -eq 0 ]; then
    printf '%s\n' "$line" >> "$work/none"
  fi
done < "$work/ids"

# Each distinct text once, in the order of the first crate that ships it, with every crate that
# does ("name version"), then the crates that ship none.
texts_out="$work/texts.md"
: > "$texts_out"
cut -f1 "$work/files" | awk '!seen[$0]++' > "$work/order"
while IFS= read -r hash; do
  users="$(awk -F'\t' -v h="$hash" '$1 == h { split($2, id, "@"); print id[1] " " id[2] }' "$work/files" \
    | awk '!seen[$0]++' | paste -sd, - | sed 's/,/, /g')"
  name="$(awk -F'\t' -v h="$hash" '$1 == h { print $3; exit }' "$work/files")"
  {
    printf '### %s\n\nUsed by: %s.\n\n' "$name" "$users"
    sed -e 's/^/    /' -e 's/^    $//' "$work/texts/$hash"
    printf '\n'
  } >> "$texts_out"
done < "$work/order"
if [ -s "$work/none" ]; then
  {
    printf '### Crates that ship no licence file\n\n'
    printf 'Their licence is the standard text in "Standard licence texts" above; for MIT, the copyright is their authors'"'"'.\n\n'
    printf '| Crate | Version | Licence | Authors |\n| --- | --- | --- | --- |\n'
    awk -F'\t' '{ split($1, id, "@"); print "| " id[1] " | " id[2] " | " $3 " | " $4 " |" }' "$work/none"
    printf '\n'
  } >> "$texts_out"
fi

TABLE="$table" awk -v begin="$begin" -v end="$end" '
  $0 == begin { print; print ""; print ENVIRON["TABLE"]; print ""; skip = 1; next }
  $0 == end   { skip = 0 }
  !skip       { print }
' "$file" > "$work/step"
awk -v begin="$texts_begin" -v end="$texts_end" -v texts="$texts_out" '
  $0 == begin { print; print ""; while ((getline l < texts) > 0) print l; skip = 1; next }
  $0 == end   { skip = 0 }
  !skip       { print }
' "$work/step" > "$out"

if [ "$mode" = write ]; then
  cat "$out" > "$file"
  echo "notices: $file regenerated" >&2
elif ! diff -u "$file" "$out" >&2; then
  echo "notices: $file is stale; run scripts/notices.sh and commit the result" >&2
  exit 1
fi
