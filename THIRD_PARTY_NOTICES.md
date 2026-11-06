# Third-party notices

Emblem's own code is proprietary (`LicenseRef-Proprietary`). This file keeps the notices that its licences require. It has two parts: a hand-kept notice for the Search browser, and a section generated from the dependency list.

## Search

Emblem studies the behaviour of the Search browser (Office Commun) and some of its algorithms, and ports the ideas into Rust. Search is released under the MIT licence, whose copyright and permission notice follows. The name "Search" and its icon are not used by Emblem.

    MIT License

    Copyright (c) 2026 Office Commun

    Permission is hereby granted, free of charge, to any person obtaining a copy
    of this software and associated documentation files (the "Software"), to deal
    in the Software without restriction, including without limitation the rights
    to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
    copies of the Software, and to permit persons to whom the Software is
    furnished to do so, subject to the following conditions:

    The above copyright notice and this permission notice shall be included in all
    copies or substantial portions of the Software.

    THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
    IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
    FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
    AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
    LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
    OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
    SOFTWARE.

## Dependencies

The table below lists every third-party crate in `Cargo.lock` with the licences `cargo deny` found for it. Emblem's own crates are left out. It is generated from `cargo deny list -f tsv` by `scripts/notices.sh`. Do not edit between the markers.

After you add, remove or upgrade a dependency, regenerate the table and commit the result:

    scripts/notices.sh

`scripts/ci-local.sh` and CI run `scripts/notices.sh --check`, which changes nothing and fails when the table is stale. `scripts/notices.sh` needs `cargo-deny` (`cargo install --locked cargo-deny`).

<!-- BEGIN GENERATED: cargo deny list -->

| Crate | Version | Licences |
| --- | --- | --- |
| itoa | 1.0.18 | Apache-2.0, MIT |
| memchr | 2.8.3 | MIT, Unlicense |
| serde_core | 1.0.229 | Apache-2.0, MIT |
| serde_json | 1.0.154 | Apache-2.0, MIT |
| serde_spanned | 1.1.2 | Apache-2.0, MIT |
| toml | 1.2.0+spec-1.1.0 | Apache-2.0, MIT |
| toml_datetime | 1.1.2+spec-1.1.0 | Apache-2.0, MIT |
| toml_parser | 1.1.5+spec-1.1.0 | Apache-2.0, MIT |
| toml_writer | 1.2.0+spec-1.1.0 | Apache-2.0, MIT |
| winnow | 1.0.5 | MIT |
| zmij | 1.0.23 | MIT |

<!-- END GENERATED -->
