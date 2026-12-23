# 2026-12-23: the app built for size, and CI checks the size budget

The owner: "make decision for me and go ahead". The Mac app was 19.3 MB of its 20 MB budget (ADR-001) after MCP Phase 3, so the next feature would have broken `cargo xtask bundle`, and with it the release.

## Measured
`cargo bloat --crates`: std 1.8 MiB, gpui 1.5, emblem 1.4, emblem_engine 1.4, psl 0.8, redb 0.5, image 0.5, and smaller.
- **The image formats can't be dropped.** gpui (pinned Zed revision) turns on `exr`, `hdr`, `dds`, `tiff` and others.
- **Per-crate `opt-level = "z"` overrides do nothing under fat LTO.** For `exr`, `tiff`, `image`, `psl`, `schemars` and `serde_path_to_error` they saved 16 KB. Reverted.
- **`opt-level = "s"` for the release profile:**

| | opt-level 3 | opt-level "s" |
|---|---|---|
| binary | 19.79 MB | **15.92 MB** (−20%) |
| app (`xtask bundle`) | 19.3 MB | **15.6 MB** |
| own footprint, `bench footprint --runs 3`, median | 79.5 MB | 79.7 MB |
| CPU for 200 tab switches 20 ms apart (3 runs) | 0.05 s each | 0.04–0.06 s |
| release build | ~165 s | ~116 s |

`[decided-by-agent]`: `opt-level = "s"`. Footprint and CPU are the same within noise, and the page work is WebKit's, so this setting doesn't touch it. R1 holds by measurement.

## CI
The macOS job gained the step `cargo xtask bundle --out target/ci-bundle` (ad-hoc signed, no smoke), which fails over the budget. That's a `.github` edit on the owner's delegation. It's a step in the existing job, not a new one, because macOS runners are scarce, and it adds about 2–3 minutes. #121 crept past the budget unseen because nothing built the bundle.

## Still open
- A real interaction-latency measure (frame times) would make the CPU check stronger than the tab-switch proxy.
