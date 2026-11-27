# The Windows CI job (.github/workflows/ci.yml, job `check-windows`) on this machine, the same steps:
#   cargo fmt --all --check
#   cargo clippy --workspace --exclude emblem-sys-mac --exclude emblem-web-wk --all-targets --locked -- -D warnings
#   cargo xtask verify                                      (layers, purity, unsafe, tests, commands-complete)
#   cargo deny check licenses bans                          (needs cargo-deny)
# The two macOS-only crates (emblem-sys-mac, emblem-web-wk) are never built on Windows. The notices
# check (scripts/notices.sh) is a bash script and runs in the macOS job. Twin of scripts/ci-local.sh.
# Run from anywhere inside the repo:  pwsh scripts/ci-local.ps1   (or powershell -File ...)
$ErrorActionPreference = 'Stop'

if ($args.Count -ne 0) {
    Write-Error "usage: scripts/ci-local.ps1"
    exit 2
}

Set-Location (git rev-parse --show-toplevel)

cargo deny --version *> $null
if ($LASTEXITCODE -ne 0) {
    Write-Host "ci-local: cargo-deny is not installed; install it once:"
    Write-Host "  cargo install --locked cargo-deny@0.20.2"
    exit 1
}

function Step([string]$label, [scriptblock]$run) {
    Write-Host "ci-local: $label"
    & $run
    if ($LASTEXITCODE -ne 0) {
        Write-Host "ci-local: FAILED: $label"
        exit 1
    }
}

Step "cargo fmt --all --check" { cargo fmt --all --check }
Step "cargo clippy --workspace --exclude emblem-sys-mac --exclude emblem-web-wk --all-targets --locked -- -D warnings" {
    cargo clippy --workspace --exclude emblem-sys-mac --exclude emblem-web-wk --all-targets --locked -- -D warnings
}
Step "cargo xtask verify" { cargo xtask verify }
Step "cargo deny check licenses bans" { cargo deny check licenses bans }
Write-Host "ci-local: ok"
