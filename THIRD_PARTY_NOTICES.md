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
| block-buffer | 0.12.1 | Apache-2.0, MIT |
| cfg-if | 1.0.5 | Apache-2.0, MIT |
| const-oid | 0.10.2 | Apache-2.0, MIT |
| cpufeatures | 0.3.1 | Apache-2.0, MIT |
| crypto-common | 0.2.2 | Apache-2.0, MIT |
| digest | 0.11.3 | Apache-2.0, MIT |
| displaydoc | 0.2.7 | Apache-2.0, MIT |
| dyn-clone | 1.0.20 | Apache-2.0, MIT |
| form_urlencoded | 1.2.2 | Apache-2.0, MIT |
| hybrid-array | 0.4.15 | Apache-2.0, MIT |
| icu_collections | 2.4.0 | Unicode-3.0 |
| icu_locale_core | 2.4.0 | Unicode-3.0 |
| icu_normalizer | 2.4.0 | Unicode-3.0 |
| icu_normalizer_data | 2.4.0 | Unicode-3.0 |
| icu_properties | 2.4.0 | Unicode-3.0 |
| icu_properties_data | 2.4.0 | Unicode-3.0 |
| icu_provider | 2.4.0 | Unicode-3.0 |
| idna | 1.1.0 | Apache-2.0, MIT |
| idna_adapter | 1.2.2 | Apache-2.0, MIT |
| itoa | 1.0.18 | Apache-2.0, MIT |
| libc | 0.2.191 | Apache-2.0, MIT |
| litemap | 0.8.3 | Unicode-3.0 |
| memchr | 2.8.3 | MIT, Unlicense |
| percent-encoding | 2.3.2 | Apache-2.0, MIT |
| potential_utf | 0.1.6 | Unicode-3.0 |
| proc-macro2 | 1.0.107 | Apache-2.0, MIT |
| psl | 2.1.248 | Apache-2.0, MIT |
| psl-types | 2.0.11 | Apache-2.0, MIT |
| quote | 1.0.47 | Apache-2.0, MIT |
| redb | 4.5.0 | Apache-2.0, MIT |
| ref-cast | 1.0.27 | Apache-2.0, MIT |
| ref-cast-impl | 1.0.27 | Apache-2.0, MIT |
| schemars | 1.2.3 | MIT |
| schemars_derive | 1.2.3 | MIT |
| serde | 1.0.229 | Apache-2.0, MIT |
| serde_core | 1.0.229 | Apache-2.0, MIT |
| serde_derive | 1.0.229 | Apache-2.0, MIT |
| serde_derive_internals | 0.30.0 | Apache-2.0, MIT |
| serde_json | 1.0.154 | Apache-2.0, MIT |
| serde_path_to_error | 0.1.20 | Apache-2.0, MIT |
| serde_spanned | 1.1.2 | Apache-2.0, MIT |
| sha2 | 0.11.1 | Apache-2.0, MIT |
| smallvec | 1.16.4 | Apache-2.0, MIT |
| stable_deref_trait | 1.2.1 | Apache-2.0, MIT |
| syn | 3.0.9 | Apache-2.0, MIT |
| synstructure | 0.14.0 | MIT |
| thiserror | 2.0.21 | Apache-2.0, MIT |
| thiserror-impl | 2.0.21 | Apache-2.0, MIT |
| tinystr | 0.8.5 | Unicode-3.0 |
| toml | 1.2.0+spec-1.1.0 | Apache-2.0, MIT |
| toml_datetime | 1.1.2+spec-1.1.0 | Apache-2.0, MIT |
| toml_parser | 1.1.5+spec-1.1.0 | Apache-2.0, MIT |
| toml_writer | 1.2.0+spec-1.1.0 | Apache-2.0, MIT |
| typenum | 1.20.1 | Apache-2.0, MIT |
| unicode-ident | 1.0.27 | Apache-2.0, MIT, Unicode-3.0 |
| url | 2.5.8 | Apache-2.0, MIT |
| utf8_iter | 1.1.0 | Apache-2.0, MIT |
| utf_types | 1.0.0 | Apache-2.0, MIT |
| winnow | 1.0.5 | MIT |
| writeable | 0.6.4 | Unicode-3.0 |
| yoke | 0.8.4 | Unicode-3.0 |
| yoke-derive | 0.8.4 | Unicode-3.0 |
| zerofrom | 0.1.8 | Unicode-3.0 |
| zerofrom-derive | 0.1.8 | Unicode-3.0 |
| zerotrie | 0.2.5 | Unicode-3.0 |
| zerovec | 0.11.9 | Unicode-3.0 |
| zerovec-derive | 0.11.7 | Unicode-3.0 |
| zmij | 1.0.23 | MIT |

<!-- END GENERATED -->
