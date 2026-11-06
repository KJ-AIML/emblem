#!/usr/bin/env bash
# The CI workflow (.github/workflows/ci.yml, job `check`) on this machine, the same steps:
#   cargo fmt --all --check
#   cargo clippy --workspace --all-targets -- -D warnings   (also the backstop for SAFETY comments)
#   cargo xtask verify                                      (layers, purity, unsafe, tests)
#   cargo deny check licenses bans                          (needs cargo-deny)
#   scripts/notices.sh --check                              (THIRD_PARTY_NOTICES.md is up to date)
# and, only with EMBLEM_CI_UI=1 (it needs a logged-in GUI session, so it is not in CI):
#   cargo xtask bench demo-local                            (the P2 memory demo, ADR-001 §6)
# The pre-push hook (scripts/git-hooks/pre-push) runs this script. No remote exists yet, so
# this script and the hook are the gate until the owner adds one.
set -euo pipefail

if [ "$#" -ne 0 ]; then
  echo "usage: $0" >&2
  exit 2
fi

cd "$(git rev-parse --show-toplevel)"

if ! cargo deny --version >/dev/null 2>&1; then
  echo "ci-local: cargo-deny is not installed; install it once:" >&2
  echo "  cargo install --locked cargo-deny" >&2
  exit 1
fi

echo "ci-local: cargo fmt --all --check" >&2
cargo fmt --all --check
echo "ci-local: cargo clippy --workspace --all-targets -- -D warnings" >&2
cargo clippy --workspace --all-targets -- -D warnings
echo "ci-local: cargo xtask verify" >&2
cargo xtask verify
echo "ci-local: cargo deny check licenses bans" >&2
cargo deny check licenses bans
echo "ci-local: scripts/notices.sh --check" >&2
scripts/notices.sh --check
if [ "${EMBLEM_CI_UI:-}" = "1" ]; then
  echo "ci-local: cargo xtask bench demo-local (EMBLEM_CI_UI=1)" >&2
  cargo xtask bench demo-local
else
  echo "ci-local: skipping cargo xtask bench demo-local (set EMBLEM_CI_UI=1 in a GUI session)" >&2
fi
echo "ci-local: ok" >&2
