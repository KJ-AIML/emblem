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
| accesskit | 0.24.1 | Apache-2.0, MIT |
| accesskit_consumer | 0.38.0 | Apache-2.0, MIT |
| accesskit_macos | 0.26.3 | Apache-2.0, MIT |
| accesskit_windows | 0.34.0 | Apache-2.0, MIT |
| addr2line | 0.27.1 | Apache-2.0, MIT |
| adler2 | 2.0.1 | 0BSD, Apache-2.0, MIT |
| aes | 0.8.4 | Apache-2.0, MIT |
| aho-corasick | 1.1.5 | MIT, Unlicense |
| allocator-api2 | 0.2.21 | Apache-2.0, MIT |
| android_system_properties | 0.1.6 | Apache-2.0, MIT |
| anyhow | 1.0.104 | Apache-2.0, MIT |
| arrayref | 0.3.9 | BSD-2-Clause |
| arrayvec | 0.7.8 | Apache-2.0, MIT |
| ash | 0.38.0+1.3.281 | Apache-2.0, MIT |
| ashpd | 0.13.13 | MIT |
| async-broadcast | 0.7.2 | Apache-2.0, MIT |
| async-channel | 2.5.0 | Apache-2.0, MIT |
| async-executor | 1.14.1 | Apache-2.0, MIT |
| async-fs | 2.2.0 | Apache-2.0, MIT |
| async-io | 2.6.0 | Apache-2.0, MIT |
| async-lock | 3.5.0 | Apache-2.0, MIT |
| async-net | 2.0.0 | Apache-2.0, MIT |
| async-process | 2.5.0 | Apache-2.0, MIT |
| async-recursion | 1.2.0 | Apache-2.0, MIT |
| async-signal | 0.2.14 | Apache-2.0, MIT |
| async-task | 4.7.1 | Apache-2.0, MIT |
| async-trait | 0.1.92 | Apache-2.0, MIT |
| atomic-waker | 1.1.2 | Apache-2.0, MIT |
| autocfg | 1.5.1 | Apache-2.0, MIT |
| backtrace | 0.3.77 | Apache-2.0, MIT |
| base64 | 0.22.1 | Apache-2.0, MIT |
| base64 | 0.23.1 | Apache-2.0, MIT |
| base64ct | 1.8.3 | Apache-2.0, MIT |
| bit-set | 0.11.1 | Apache-2.0, MIT |
| bit-vec | 0.10.1 | Apache-2.0, MIT |
| bit_field | 0.10.3 | Apache-2.0, MIT |
| bitflags | 1.3.2 | Apache-2.0, MIT |
| bitflags | 2.13.2 | Apache-2.0, MIT |
| block-buffer | 0.10.4 | Apache-2.0, MIT |
| block-buffer | 0.12.1 | Apache-2.0, MIT |
| block-padding | 0.3.3 | Apache-2.0, MIT |
| block2 | 0.6.2 | MIT |
| blocking | 1.7.0 | Apache-2.0, MIT |
| bumpalo | 3.20.3 | Apache-2.0, MIT |
| bytemuck | 1.25.2 | Apache-2.0, MIT, Zlib |
| bytemuck_derive | 1.12.1 | Apache-2.0, MIT, Zlib |
| byteorder | 1.5.0 | MIT, Unlicense |
| byteorder-lite | 0.1.0 | MIT, Unlicense |
| bytes | 1.12.1 | MIT |
| calloop | 0.14.5 | MIT |
| cbc | 0.1.2 | Apache-2.0, MIT |
| cbindgen | 0.28.0 | MPL-2.0 |
| cc | 1.11.1 | Apache-2.0, MIT |
| cfg-if | 1.0.5 | Apache-2.0, MIT |
| cfg_aliases | 0.2.2 | MIT |
| chrono | 0.4.45 | Apache-2.0, MIT |
| cipher | 0.4.4 | Apache-2.0, MIT |
| codespan-reporting | 0.13.1 | Apache-2.0 |
| collections | 0.1.0 | Apache-2.0 |
| color_quant | 1.1.0 | MIT |
| concurrent-queue | 2.5.0 | Apache-2.0, MIT |
| console_error_panic_hook | 0.1.7 | Apache-2.0, MIT |
| const-oid | 0.10.2 | Apache-2.0, MIT |
| convert_case | 0.10.0 | MIT |
| core-foundation | 0.10.1 | Apache-2.0, MIT |
| core-foundation-sys | 0.8.7 | Apache-2.0, MIT |
| core-graphics | 0.24.0 | Apache-2.0, MIT |
| core-graphics-types | 0.2.0 | Apache-2.0, MIT |
| core-text | 21.0.0 | Apache-2.0, MIT |
| core_maths | 0.1.1 | MIT |
| cosmic-text | 0.19.0 | Apache-2.0, MIT |
| cpufeatures | 0.2.17 | Apache-2.0, MIT |
| cpufeatures | 0.3.1 | Apache-2.0, MIT |
| crc32fast | 1.5.4 | Apache-2.0, MIT |
| crossbeam-deque | 0.8.8 | Apache-2.0, MIT |
| crossbeam-epoch | 0.9.21 | Apache-2.0, MIT |
| crossbeam-utils | 0.8.23 | Apache-2.0, MIT |
| crunchy | 0.2.4 | MIT |
| crypto-common | 0.1.7 | Apache-2.0, MIT |
| crypto-common | 0.2.2 | Apache-2.0, MIT |
| ct-codecs | 1.1.8 | MIT |
| ctor | 1.0.13 | Apache-2.0, MIT |
| data-url | 0.3.2 | Apache-2.0, MIT |
| der | 0.8.3 | Apache-2.0, MIT |
| deranged | 0.5.9 | Apache-2.0, MIT |
| derive_more | 2.1.1 | MIT |
| derive_more-impl | 2.1.1 | MIT |
| derive_refineable | 0.1.0 | Apache-2.0 |
| digest | 0.10.7 | Apache-2.0, MIT |
| digest | 0.11.3 | Apache-2.0, MIT |
| dirs | 6.0.0 | Apache-2.0, MIT |
| dirs-sys | 0.5.0 | Apache-2.0, MIT |
| dispatch2 | 0.3.1 | Apache-2.0, MIT, Zlib |
| displaydoc | 0.2.7 | Apache-2.0, MIT |
| dlib | 0.5.3 | MIT |
| document-features | 0.2.12 | Apache-2.0, MIT |
| dunce | 1.0.5 | Apache-2.0, CC0-1.0, MIT-0 |
| dwrote | 0.11.5 | MPL-2.0 |
| dyn-clone | 1.0.20 | Apache-2.0, MIT |
| either | 1.19.0 | Apache-2.0, MIT |
| embed-resource | 3.0.12 | MIT |
| endi | 1.1.1 | MIT |
| enumflags2 | 0.7.12 | Apache-2.0, MIT |
| enumflags2_derive | 0.7.12 | Apache-2.0, MIT |
| enumn | 0.1.14 | Apache-2.0, MIT |
| equivalent | 1.0.3 | Apache-2.0, MIT |
| errno | 0.3.14 | Apache-2.0, MIT |
| etagere | 0.2.15 | Apache-2.0, MIT |
| euclid | 0.22.14 | Apache-2.0, MIT |
| event-listener | 5.4.2 | Apache-2.0, MIT |
| event-listener-strategy | 0.5.4 | Apache-2.0, MIT |
| exr | 1.74.2 | BSD-3-Clause |
| fastrand | 2.5.0 | Apache-2.0, MIT |
| fax | 0.2.7 | MIT |
| fdeflate | 0.3.7 | Apache-2.0, MIT |
| find-msvc-tools | 0.1.15 | Apache-2.0, MIT |
| flate2 | 1.1.11 | Apache-2.0, MIT |
| float-cmp | 0.9.0 | MIT |
| float-ord | 0.3.2 | Apache-2.0, MIT |
| float_next_after | 1.0.0 | MIT |
| flume | 0.12.0 | Apache-2.0, MIT |
| foldhash | 0.2.0 | Zlib |
| font-types | 0.11.3 | Apache-2.0, MIT |
| font-types | 0.12.7 | Apache-2.0, MIT |
| fontconfig-parser | 0.5.8 | MIT |
| fontdb | 0.23.0 | MIT |
| foreign-types | 0.3.2 | Apache-2.0, MIT |
| foreign-types | 0.5.0 | Apache-2.0, MIT |
| foreign-types-macros | 0.2.4 | Apache-2.0, MIT |
| foreign-types-shared | 0.1.1 | Apache-2.0, MIT |
| foreign-types-shared | 0.3.1 | Apache-2.0, MIT |
| form_urlencoded | 1.2.2 | Apache-2.0, MIT |
| freetype-sys | 0.20.1 | MIT |
| futures | 0.3.34 | Apache-2.0, MIT |
| futures-channel | 0.3.34 | Apache-2.0, MIT |
| futures-core | 0.3.34 | Apache-2.0, MIT |
| futures-executor | 0.3.34 | Apache-2.0, MIT |
| futures-io | 0.3.34 | Apache-2.0, MIT |
| futures-lite | 2.6.1 | Apache-2.0, MIT |
| futures-macro | 0.3.34 | Apache-2.0, MIT |
| futures-sink | 0.3.34 | Apache-2.0, MIT |
| futures-task | 0.3.34 | Apache-2.0, MIT |
| futures-util | 0.3.34 | Apache-2.0, MIT |
| generic-array | 0.14.7 | MIT |
| getrandom | 0.3.4 | Apache-2.0, MIT |
| getrandom | 0.4.3 | Apache-2.0, MIT |
| gif | 0.14.2 | Apache-2.0, MIT |
| gimli | 0.34.0 | Apache-2.0, MIT |
| gl_generator | 0.14.0 | Apache-2.0 |
| glow | 0.18.0 | Apache-2.0, MIT, Zlib |
| glutin_wgl_sys | 0.6.1 | Apache-2.0 |
| gpu-allocator | 0.28.0 | Apache-2.0, MIT |
| gpui | 0.2.2 | Apache-2.0 |
| gpui_apple | 0.1.0 | Apache-2.0 |
| gpui_ios | 0.1.0 | Apache-2.0 |
| gpui_linux | 0.1.0 | Apache-2.0 |
| gpui_macos | 0.1.0 | Apache-2.0 |
| gpui_macros | 0.1.0 | Apache-2.0 |
| gpui_platform | 0.1.0 | Apache-2.0 |
| gpui_shared_string | 0.1.0 | Apache-2.0 |
| gpui_util | 0.1.0 | Apache-2.0 |
| gpui_web | 0.1.0 | Apache-2.0 |
| gpui_wgpu | 0.1.0 | Apache-2.0 |
| gpui_windows | 0.1.0 | Apache-2.0 |
| half | 2.7.1 | Apache-2.0, MIT |
| harfrust | 0.5.2 | MIT |
| hash32 | 0.3.1 | Apache-2.0, MIT |
| hashbrown | 0.16.1 | Apache-2.0, MIT |
| hashbrown | 0.17.1 | Apache-2.0, MIT |
| heapless | 0.9.3 | Apache-2.0, MIT |
| heck | 0.4.1 | Apache-2.0, MIT |
| heck | 0.5.0 | Apache-2.0, MIT |
| hermit-abi | 0.5.3 | Apache-2.0, MIT |
| hex | 0.4.3 | Apache-2.0, MIT |
| hkdf | 0.12.4 | Apache-2.0, MIT |
| hmac | 0.12.1 | Apache-2.0, MIT |
| html5ever | 0.40.1 | Apache-2.0, MIT |
| http | 1.5.0 | Apache-2.0, MIT |
| http-body | 1.1.0 | MIT |
| http_client | 0.1.0 | Apache-2.0 |
| httparse | 1.10.1 | Apache-2.0, MIT |
| hybrid-array | 0.4.15 | Apache-2.0, MIT |
| iana-time-zone | 0.1.65 | Apache-2.0, MIT |
| iana-time-zone-haiku | 0.1.2 | Apache-2.0, MIT |
| icu_collections | 2.4.0 | Unicode-3.0 |
| icu_locale_core | 2.4.0 | Unicode-3.0 |
| icu_locale_fallback | 2.4.0 | Unicode-3.0 |
| icu_locale_fallback_data | 2.4.0 | Unicode-3.0 |
| icu_normalizer | 2.4.0 | Unicode-3.0 |
| icu_normalizer_data | 2.4.0 | Unicode-3.0 |
| icu_properties | 2.4.0 | Unicode-3.0 |
| icu_properties_data | 2.4.0 | Unicode-3.0 |
| icu_provider | 2.4.0 | Unicode-3.0 |
| icu_segmenter | 2.4.0 | Unicode-3.0 |
| icu_segmenter_data | 2.4.0 | Unicode-3.0 |
| idna | 1.1.0 | Apache-2.0, MIT |
| idna_adapter | 1.2.2 | Apache-2.0, MIT |
| image | 0.25.10 | Apache-2.0, MIT |
| image-webp | 0.2.4 | Apache-2.0, MIT |
| imagesize | 0.14.0 | MIT |
| indexmap | 2.14.2 | Apache-2.0, MIT |
| inout | 0.1.4 | Apache-2.0, MIT |
| inventory | 0.3.25 | Apache-2.0, MIT |
| itertools | 0.14.0 | Apache-2.0, MIT |
| itoa | 1.0.18 | Apache-2.0, MIT |
| jni-sys | 0.3.1 | Apache-2.0, MIT |
| jni-sys | 0.4.1 | Apache-2.0, MIT |
| jni-sys-macros | 0.4.1 | Apache-2.0, MIT |
| js-sys | 0.3.107 | Apache-2.0, MIT |
| khronos-egl | 6.0.0 | Apache-2.0, MIT |
| khronos_api | 3.1.0 | Apache-2.0 |
| kurbo | 0.13.1 | Apache-2.0, MIT |
| lazy_static | 1.5.1 | Apache-2.0, MIT |
| lebe | 0.5.3 | BSD-3-Clause |
| libc | 0.2.191 | Apache-2.0, MIT |
| libloading | 0.8.9 | ISC |
| libm | 0.2.16 | MIT |
| libredox | 0.1.25 | MIT |
| linebender_resource_handle | 0.1.1 | Apache-2.0, MIT |
| link-section | 0.19.3 | Apache-2.0, MIT |
| linktime-proc-macro | 0.2.3 | Apache-2.0, MIT |
| linux-raw-sys | 0.12.1 | Apache-2.0, Apache-2.0 WITH LLVM-exception, MIT |
| litemap | 0.8.3 | Unicode-3.0 |
| litrs | 1.0.1 | Apache-2.0, MIT |
| lock_api | 0.4.14 | Apache-2.0, MIT |
| log | 0.4.35 | Apache-2.0, MIT |
| lyon | 1.0.19 | Apache-2.0, MIT |
| lyon_algorithms | 1.0.22 | Apache-2.0, MIT |
| lyon_geom | 1.0.20 | Apache-2.0, MIT |
| lyon_path | 1.0.19 | Apache-2.0, MIT |
| lyon_tessellation | 1.0.23 | Apache-2.0, MIT |
| mac-notification-sys | 0.6.15 | Apache-2.0, MIT |
| mach2 | 0.6.0 | Apache-2.0, BSD-2-Clause, MIT |
| macro_rules_attribute | 0.2.3 | Apache-2.0, MIT, Zlib |
| macro_rules_attribute-proc_macro | 0.2.3 | Apache-2.0, MIT, Zlib |
| markup5ever | 0.40.0 | Apache-2.0, MIT |
| md-5 | 0.10.6 | Apache-2.0, MIT |
| memchr | 2.8.3 | MIT, Unlicense |
| memmap2 | 0.9.12 | Apache-2.0, MIT |
| memoffset | 0.9.1 | MIT |
| minisign | 0.10.0 | MIT |
| minisign-verify | 0.3.0 | MIT |
| miniz_oxide | 0.8.9 | Apache-2.0, MIT, Zlib |
| miniz_oxide | 0.9.1 | Apache-2.0, MIT, Zlib |
| moxcms | 0.8.1 | Apache-2.0, BSD-3-Clause |
| naga | 30.0.0 | Apache-2.0, MIT |
| naga-types | 30.0.0 | Apache-2.0, MIT |
| native-tls | 0.2.18 | Apache-2.0, MIT |
| ndk-sys | 0.6.0+11769913 | Apache-2.0, MIT |
| new_debug_unreachable | 1.0.6 | MIT |
| nix | 0.31.3 | MIT |
| notify-rust | 4.18.2 | Apache-2.0, MIT |
| num | 0.4.3 | Apache-2.0, MIT |
| num-bigint | 0.4.8 | Apache-2.0, MIT |
| num-bigint-dig | 0.9.1 | Apache-2.0, MIT |
| num-complex | 0.4.6 | Apache-2.0, MIT |
| num-conv | 0.2.2 | Apache-2.0, MIT |
| num-integer | 0.1.47 | Apache-2.0, MIT |
| num-iter | 0.1.46 | Apache-2.0, MIT |
| num-rational | 0.4.2 | Apache-2.0, MIT |
| num-traits | 0.2.19 | Apache-2.0, MIT |
| num_cpus | 1.17.0 | Apache-2.0, MIT |
| objc-sys | 0.3.5 | MIT |
| objc2 | 0.5.3 | MIT |
| objc2 | 0.6.5 | MIT |
| objc2-app-kit | 0.2.2 | MIT |
| objc2-app-kit | 0.3.2 | Apache-2.0, MIT, Zlib |
| objc2-cloud-kit | 0.3.2 | Apache-2.0, MIT, Zlib |
| objc2-core-data | 0.3.2 | Apache-2.0, MIT, Zlib |
| objc2-core-foundation | 0.3.2 | Apache-2.0, MIT, Zlib |
| objc2-core-graphics | 0.3.2 | Apache-2.0, MIT, Zlib |
| objc2-core-image | 0.3.2 | Apache-2.0, MIT, Zlib |
| objc2-core-text | 0.3.2 | Apache-2.0, MIT, Zlib |
| objc2-core-video | 0.3.2 | Apache-2.0, MIT, Zlib |
| objc2-encode | 4.1.0 | MIT |
| objc2-foundation | 0.2.2 | MIT |
| objc2-foundation | 0.3.2 | MIT |
| objc2-javascript-core | 0.3.2 | Apache-2.0, MIT, Zlib |
| objc2-metal | 0.3.2 | Apache-2.0, MIT, Zlib |
| objc2-quartz-core | 0.3.2 | Apache-2.0, MIT, Zlib |
| objc2-security | 0.3.2 | Apache-2.0, MIT, Zlib |
| objc2-ui-kit | 0.3.2 | Apache-2.0, MIT, Zlib |
| objc2-uniform-type-identifiers | 0.3.2 | Apache-2.0, MIT, Zlib |
| objc2-user-notifications | 0.3.2 | Apache-2.0, MIT, Zlib |
| objc2-web-kit | 0.3.2 | Apache-2.0, MIT, Zlib |
| object | 0.40.0 | Apache-2.0, MIT |
| once_cell | 1.21.4 | Apache-2.0, MIT |
| oo7 | 0.6.0 | MIT |
| openssl | 0.10.82 | Apache-2.0 |
| openssl-macros | 0.1.1 | Apache-2.0, MIT |
| openssl-probe | 0.2.2 | Apache-2.0, MIT |
| openssl-sys | 0.9.118 | MIT |
| option-ext | 0.2.0 | MPL-2.0 |
| ordered-float | 5.5.1 | MIT |
| ordered-stream | 0.2.0 | Apache-2.0, MIT |
| parking | 2.2.1 | Apache-2.0, MIT |
| parking_lot | 0.12.5 | Apache-2.0, MIT |
| parking_lot_core | 0.9.12 | Apache-2.0, MIT |
| paste | 1.0.15 | Apache-2.0, MIT |
| pastey | 0.2.3 | Apache-2.0, MIT |
| pathfinder_geometry | 0.5.1 | Apache-2.0, MIT |
| pathfinder_simd | 0.5.6 | Apache-2.0, MIT |
| pbkdf2 | 0.12.2 | Apache-2.0, MIT |
| pem-rfc7468 | 1.0.0 | Apache-2.0, MIT |
| percent-encoding | 2.3.2 | Apache-2.0, MIT |
| phf | 0.14.0 | MIT |
| phf_codegen | 0.14.0 | MIT |
| phf_generator | 0.14.0 | MIT |
| phf_shared | 0.14.0 | MIT |
| pico-args | 0.5.0 | MIT |
| pin-project | 1.1.13 | Apache-2.0, MIT |
| pin-project-internal | 1.1.13 | Apache-2.0, MIT |
| pin-project-lite | 0.2.17 | Apache-2.0, MIT |
| piper | 0.2.5 | Apache-2.0, MIT |
| pkg-config | 0.3.34 | Apache-2.0, MIT |
| png | 0.17.16 | Apache-2.0, MIT |
| png | 0.18.1 | Apache-2.0, MIT |
| polling | 3.11.0 | Apache-2.0, MIT |
| pollster | 0.4.0 | Apache-2.0, MIT |
| polycool | 0.4.0 | Apache-2.0, MIT |
| portable-atomic | 1.15.0 | Apache-2.0, MIT |
| portable-atomic-util | 0.2.8 | Apache-2.0, MIT |
| potential_utf | 0.1.6 | Unicode-3.0 |
| powerfmt | 0.2.1 | Apache-2.0, MIT |
| ppv-lite86 | 0.2.21 | Apache-2.0, MIT |
| precomputed-hash | 0.1.1 | MIT |
| presser | 0.3.1 | Apache-2.0, MIT |
| proc-macro-crate | 3.5.0 | Apache-2.0, MIT |
| proc-macro2 | 1.0.107 | Apache-2.0, MIT |
| profiling | 1.0.18 | Apache-2.0, MIT |
| profiling-procmacros | 1.0.18 | Apache-2.0, MIT |
| psl | 2.1.248 | Apache-2.0, MIT |
| psl-types | 2.0.11 | Apache-2.0, MIT |
| pulp | 0.22.3 | MIT |
| pulp-wasm-simd-flag | 0.1.1 | MIT |
| pxfm | 0.1.30 | Apache-2.0, BSD-3-Clause |
| qoi | 0.4.1 | Apache-2.0, MIT |
| quick-error | 2.0.1 | Apache-2.0, MIT |
| quote | 1.0.47 | Apache-2.0, MIT |
| r-efi | 5.3.0 | Apache-2.0, LGPL-2.1-or-later, MIT |
| r-efi | 6.0.0 | Apache-2.0, LGPL-2.1-or-later, MIT |
| rand | 0.9.5 | Apache-2.0, MIT |
| rand_chacha | 0.9.0 | Apache-2.0, MIT |
| rand_core | 0.9.5 | Apache-2.0, MIT |
| range-alloc | 0.1.5 | Apache-2.0, MIT |
| rangemap | 1.8.0 | Apache-2.0, MIT |
| raw-cpuid | 11.6.0 | MIT |
| raw-window-handle | 0.6.2 | Apache-2.0, MIT, Zlib |
| raw-window-metal | 1.1.0 | Apache-2.0, MIT |
| rayon | 1.12.0 | Apache-2.0, MIT |
| rayon-core | 1.13.0 | Apache-2.0, MIT |
| read-fonts | 0.37.0 | Apache-2.0, MIT |
| read-fonts | 0.41.0 | Apache-2.0, MIT |
| reborrow | 0.5.5 | MIT |
| redb | 4.5.0 | Apache-2.0, MIT |
| redox_syscall | 0.5.18 | MIT |
| redox_users | 0.5.3 | MIT |
| ref-cast | 1.0.27 | Apache-2.0, MIT |
| ref-cast-impl | 1.0.27 | Apache-2.0, MIT |
| refineable | 0.1.0 | Apache-2.0 |
| regex | 1.13.1 | Apache-2.0, MIT |
| regex-automata | 0.4.18 | Apache-2.0, MIT |
| regex-syntax | 0.8.11 | Apache-2.0, MIT |
| renderdoc-sys | 1.1.0 | Apache-2.0, MIT |
| resvg | 0.46.0 | Apache-2.0, MIT |
| rgb | 0.8.53 | MIT |
| roxmltree | 0.20.0 | Apache-2.0, MIT |
| roxmltree | 0.21.2 | Apache-2.0, MIT |
| rpassword | 7.5.5 | Apache-2.0 |
| rtoolbox | 0.0.6 | Apache-2.0 |
| rustc-demangle | 0.1.28 | Apache-2.0, MIT |
| rustc-hash | 1.1.0 | Apache-2.0, MIT |
| rustc-hash | 2.1.3 | Apache-2.0, MIT |
| rustc_version | 0.4.1 | Apache-2.0, MIT |
| rustix | 1.1.6 | Apache-2.0, Apache-2.0 WITH LLVM-exception, MIT |
| rustls-pki-types | 1.15.1 | Apache-2.0, MIT |
| rustversion | 1.0.23 | Apache-2.0, MIT |
| rustybuzz | 0.20.1 | MIT |
| ryu | 1.0.23 | Apache-2.0, BSL-1.0 |
| salsa20 | 0.10.2 | Apache-2.0, MIT |
| same-file | 1.0.6 | MIT, Unlicense |
| schannel | 0.1.30 | MIT |
| scheduler | 0.1.0 | Apache-2.0 |
| schemars | 1.2.3 | MIT |
| schemars_derive | 1.2.3 | MIT |
| scopeguard | 1.2.0 | Apache-2.0, MIT |
| scrypt | 0.11.0 | Apache-2.0, MIT |
| seahash | 4.1.0 | MIT |
| security-framework | 3.7.0 | Apache-2.0, MIT |
| security-framework-sys | 2.17.0 | Apache-2.0, MIT |
| self_cell | 1.3.0 | Apache-2.0, GPL-2.0-only |
| semver | 1.0.28 | Apache-2.0, MIT |
| serde | 1.0.229 | Apache-2.0, MIT |
| serde_bytes | 0.11.19 | Apache-2.0, MIT |
| serde_core | 1.0.229 | Apache-2.0, MIT |
| serde_derive | 1.0.229 | Apache-2.0, MIT |
| serde_derive_internals | 0.30.0 | Apache-2.0, MIT |
| serde_json | 1.0.154 | Apache-2.0, MIT |
| serde_path_to_error | 0.1.20 | Apache-2.0, MIT |
| serde_repr | 0.1.21 | Apache-2.0, MIT |
| serde_spanned | 0.6.9 | Apache-2.0, MIT |
| serde_spanned | 1.1.2 | Apache-2.0, MIT |
| serde_urlencoded | 0.7.1 | Apache-2.0, MIT |
| sha1_smol | 1.0.1 | BSD-3-Clause |
| sha2 | 0.10.9 | Apache-2.0, MIT |
| sha2 | 0.11.1 | Apache-2.0, MIT |
| shlex | 2.0.1 | Apache-2.0, MIT |
| signal-hook-registry | 1.4.8 | Apache-2.0, MIT |
| simd-adler32 | 0.3.10 | MIT |
| simplecss | 0.2.2 | Apache-2.0, MIT |
| siphasher | 1.0.4 | Apache-2.0, MIT |
| skrifa | 0.40.0 | Apache-2.0, MIT |
| skrifa | 0.44.0 | Apache-2.0, MIT |
| slab | 0.4.12 | MIT |
| slotmap | 1.1.1 | Zlib |
| smallvec | 1.16.4 | Apache-2.0, MIT |
| smol | 2.0.2 | Apache-2.0, MIT |
| smol_str | 0.3.7 | Apache-2.0, MIT |
| spin | 0.10.1 | MIT |
| spin | 0.9.9 | MIT |
| spirv | 0.4.0+sdk-1.4.341.0 | Apache-2.0 |
| stable_deref_trait | 1.2.1 | Apache-2.0, MIT |
| static_assertions | 1.1.0 | Apache-2.0, MIT |
| strict-num | 0.1.1 | MIT |
| string_cache | 0.11.0 | Apache-2.0, MIT |
| string_cache_codegen | 0.11.2 | Apache-2.0, MIT |
| strum | 0.28.0 | MIT |
| strum_macros | 0.28.0 | MIT |
| subtle | 2.6.1 | BSD-3-Clause |
| sum_tree | 0.1.0 | Apache-2.0 |
| svg_fmt | 0.4.5 | Apache-2.0, MIT |
| svgtypes | 0.16.2 | Apache-2.0, MIT |
| swash | 0.2.10 | Apache-2.0, MIT |
| syn | 2.0.119 | Apache-2.0, MIT |
| syn | 3.0.9 | Apache-2.0, MIT |
| synstructure | 0.14.0 | MIT |
| sys-locale | 0.3.2 | Apache-2.0, MIT |
| taffy | 0.15.0 | MIT |
| tauri-winrt-notification | 0.8.1 | Apache-2.0, MIT |
| tempfile | 3.27.0 | Apache-2.0, MIT |
| tendril | 0.5.1 | Apache-2.0, MIT |
| thiserror | 2.0.21 | Apache-2.0, MIT |
| thiserror-impl | 2.0.21 | Apache-2.0, MIT |
| tiff | 0.11.3 | MIT |
| time | 0.3.55 | Apache-2.0, MIT |
| time-core | 0.1.9 | Apache-2.0, MIT |
| tiny-skia | 0.11.4 | BSD-3-Clause |
| tiny-skia-path | 0.11.4 | BSD-3-Clause |
| tinystr | 0.8.5 | Unicode-3.0 |
| tinyvec | 1.13.3 | Apache-2.0, MIT, Zlib |
| tokio | 1.54.1 | MIT |
| toml | 0.8.23 | Apache-2.0, MIT |
| toml | 1.2.0+spec-1.1.0 | Apache-2.0, MIT |
| toml_datetime | 0.6.11 | Apache-2.0, MIT |
| toml_datetime | 1.1.2+spec-1.1.0 | Apache-2.0, MIT |
| toml_edit | 0.22.27 | Apache-2.0, MIT |
| toml_edit | 0.25.18+spec-1.1.0 | Apache-2.0, MIT |
| toml_parser | 1.1.5+spec-1.1.0 | Apache-2.0, MIT |
| toml_write | 0.1.2 | Apache-2.0, MIT |
| toml_writer | 1.2.0+spec-1.1.0 | Apache-2.0, MIT |
| tracing | 0.1.44 | MIT |
| tracing-attributes | 0.1.31 | MIT |
| tracing-core | 0.1.36 | MIT |
| ttf-parser | 0.25.1 | Apache-2.0, MIT |
| typenum | 1.20.1 | Apache-2.0, MIT |
| uds_windows | 1.2.1 | MIT |
| unicode-bidi | 0.3.18 | Apache-2.0, MIT |
| unicode-bidi-mirroring | 0.4.0 | Apache-2.0, MIT |
| unicode-ccc | 0.4.0 | Apache-2.0, MIT |
| unicode-ident | 1.0.27 | Apache-2.0, MIT, Unicode-3.0 |
| unicode-linebreak | 0.1.5 | Apache-2.0 |
| unicode-properties | 0.1.3 | Apache-2.0, MIT |
| unicode-script | 0.5.9 | Apache-2.0, MIT |
| unicode-segmentation | 1.13.3 | Apache-2.0, MIT |
| unicode-vo | 0.1.0 | Apache-2.0, MIT |
| unicode-width | 0.2.3 | Apache-2.0, MIT |
| ureq | 3.5.1 | Apache-2.0, MIT |
| ureq-proto | 0.7.1 | Apache-2.0, MIT |
| url | 2.5.8 | Apache-2.0, MIT |
| usvg | 0.46.0 | Apache-2.0, MIT |
| utf8-zero | 0.8.1 | Apache-2.0, MIT |
| utf8_iter | 1.1.0 | Apache-2.0, MIT |
| utf_types | 1.0.0 | Apache-2.0, MIT |
| uuid | 1.29.0 | Apache-2.0, MIT |
| vcpkg | 0.2.15 | Apache-2.0, MIT |
| version_check | 0.9.5 | Apache-2.0, MIT |
| vswhom | 0.1.0 | MIT |
| vswhom-sys | 0.1.3 | MIT |
| waker-fn | 1.2.0 | Apache-2.0, MIT |
| walkdir | 2.5.0 | MIT, Unlicense |
| wasip2 | 1.0.4+wasi-0.2.12 | Apache-2.0, Apache-2.0 WITH LLVM-exception, MIT |
| wasm-bindgen | 0.2.130 | Apache-2.0, MIT |
| wasm-bindgen-futures | 0.4.80 | Apache-2.0, MIT |
| wasm-bindgen-macro | 0.2.130 | Apache-2.0, MIT |
| wasm-bindgen-macro-support | 0.2.130 | Apache-2.0, MIT |
| wasm-bindgen-shared | 0.2.130 | Apache-2.0, MIT |
| wasm_thread | 0.3.3 | Apache-2.0, MIT |
| wayland-sys | 0.31.11 | MIT |
| web-sys | 0.3.107 | Apache-2.0, MIT |
| web-time | 1.1.0 | Apache-2.0, MIT |
| web_atoms | 0.3.0 | Apache-2.0, MIT |
| weezl | 0.1.12 | Apache-2.0, MIT |
| wgpu | 30.0.0 | Apache-2.0, MIT |
| wgpu-core | 30.0.0 | Apache-2.0, MIT |
| wgpu-core-deps-apple | 30.0.0 | Apache-2.0, MIT |
| wgpu-core-deps-emscripten | 30.0.0 | Apache-2.0, MIT |
| wgpu-core-deps-linux-android-bsd | 30.0.0 | Apache-2.0, MIT |
| wgpu-core-deps-wasm | 30.0.0 | Apache-2.0, MIT |
| wgpu-core-deps-windows | 30.0.0 | Apache-2.0, MIT |
| wgpu-hal | 30.0.0 | Apache-2.0, MIT |
| wgpu-naga-bridge | 30.0.0 | Apache-2.0, MIT |
| wgpu-sync | 30.0.0 | Apache-2.0, MIT |
| wgpu-types | 30.0.0 | Apache-2.0, MIT |
| which | 8.0.6 | MIT |
| winapi | 0.3.9 | Apache-2.0, MIT |
| winapi-i686-pc-windows-gnu | 0.4.0 | Apache-2.0, MIT |
| winapi-util | 0.1.11 | MIT, Unlicense |
| winapi-x86_64-pc-windows-gnu | 0.4.0 | Apache-2.0, MIT |
| windows | 0.62.2 | Apache-2.0, MIT |
| windows-collections | 0.3.2 | Apache-2.0, MIT |
| windows-core | 0.62.2 | Apache-2.0, MIT |
| windows-future | 0.3.2 | Apache-2.0, MIT |
| windows-implement | 0.60.2 | Apache-2.0, MIT |
| windows-interface | 0.59.3 | Apache-2.0, MIT |
| windows-link | 0.2.1 | Apache-2.0, MIT |
| windows-numerics | 0.3.1 | Apache-2.0, MIT |
| windows-registry | 0.6.1 | Apache-2.0, MIT |
| windows-result | 0.4.1 | Apache-2.0, MIT |
| windows-strings | 0.5.1 | Apache-2.0, MIT |
| windows-sys | 0.61.2 | Apache-2.0, MIT |
| windows-threading | 0.2.1 | Apache-2.0, MIT |
| windows-version | 0.1.7 | Apache-2.0, MIT |
| winnow | 0.7.15 | MIT |
| winnow | 1.0.5 | MIT |
| winreg | 0.56.0 | MIT |
| wio | 0.2.2 | Apache-2.0, MIT |
| wit-bindgen | 0.57.1 | Apache-2.0, Apache-2.0 WITH LLVM-exception, MIT |
| writeable | 0.6.4 | Unicode-3.0 |
| xml-rs | 0.8.29 | MIT |
| xmlwriter | 0.1.0 | MIT |
| yazi | 0.2.2 | Apache-2.0, MIT |
| yeslogic-fontconfig-sys | 6.0.1 | MIT |
| yoke | 0.8.4 | Unicode-3.0 |
| yoke-derive | 0.8.4 | Unicode-3.0 |
| zbus | 5.19.0 | MIT |
| zbus_macros | 5.19.0 | MIT |
| zbus_names | 4.3.5 | MIT |
| zcheapstr | 1.2.0 | MIT |
| zed-font-kit | 0.14.1-zed | Apache-2.0, MIT |
| zeno | 0.3.3 | Apache-2.0, MIT |
| zerocopy | 0.8.63 | Apache-2.0, BSD-2-Clause, MIT |
| zerocopy-derive | 0.8.63 | Apache-2.0, BSD-2-Clause, MIT |
| zerofrom | 0.1.8 | Unicode-3.0 |
| zerofrom-derive | 0.1.8 | Unicode-3.0 |
| zeroize | 1.9.1 | Apache-2.0, MIT |
| zeroize_derive | 1.5.0 | Apache-2.0, MIT |
| zerotrie | 0.2.5 | Unicode-3.0 |
| zerovec | 0.11.9 | Unicode-3.0 |
| zerovec-derive | 0.11.7 | Unicode-3.0 |
| zmij | 1.0.23 | MIT |
| ztracing | 0.1.0 | Apache-2.0 |
| ztracing_macro | 0.1.0 | Apache-2.0 |
| zune-core | 0.5.3 | Apache-2.0, MIT, Zlib |
| zune-inflate | 0.2.54 | Apache-2.0, MIT, Zlib |
| zune-jpeg | 0.5.15 | Apache-2.0, MIT, Zlib |
| zvariant | 5.15.1 | MIT |
| zvariant_derive | 5.15.1 | MIT |
| zvariant_utils | 4.2.0 | MIT |

<!-- END GENERATED -->
