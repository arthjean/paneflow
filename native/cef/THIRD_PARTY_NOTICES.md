# CEF runtime third-party notices

The browser runtime ships the Chromium Embedded Framework 156.0.31+ge603d97+chromium-156.0.8078.100, the
`minimal` distribution pinned by [manifest.toml](manifest.toml). This file lists
every component of that distribution's `CREDITS.html` with its license and its
compatibility with GPL-3.0-or-later per the FSF license list (https://www.gnu.org/licenses/license-list.html).
It is written by `scripts/cef-license-audit.py`; rerun it after a CEF bump.

The runtime archive carries `CREDITS.html` (the full license text of every
component), CEF's `LICENSE.txt`, the SPDX document of the build graph
(`libcef.spdx.json`) and this file under `licenses/`.

Linux runtime verdict: **compatible**.

## Components that are not GPL-compatible or are unclear

`CREDITS.html` lists every component of the Chromium source tree, built or not.
A flagged component counts toward the verdict only when its source directory is
in the build graph of `//cef:libcef` (`paneflow/build-graph.txt` of the
distribution, written by `scripts/build-cef.sh`), and `scripts/check-cef-build-graph.sh`
also refuses a `libcef.so` that holds the symbols of a forbidden component.

| Component | License | Compatibility | In the build graph |
|-----------|---------|---------------|--------------------|
| 2-dim General Purpose FFT (Fast Fourier/Cosine/Sine Transform) Package | Ooura 2-D FFT notice (use, copy and modify for any purpose; distribution granted for the original package only) | unclear | no (`third_party/fft2d`) |
| Android NDK | Apache-2.0, BSD-3-Clause, BSD-4-Clause and others | incompatible | no (`third_party/android_toolchain`) |
| CF | APSL-2.0 | incompatible | no (`base/allocator/partition_allocator/src/partition_alloc/third_party/apple_apsl`) |
| Darwin | APSL-2.0 | incompatible | no (`base/allocator/partition_allocator/src/partition_alloc/third_party/apple_apsl`) |
| Darwin configd | APSL-2.0 | incompatible | no (`third_party/apple_apsl`) |
| ScreenAI Library | Apache-2.0, BSD-4-Clause and others (a library downloaded at run time) | incompatible | no (`third_party/screen-ai`) |
| UnRAR source for decompressing .RAR and other files. | UnRAR license (freeware; forbids using the code to re-create the RAR compression algorithm) | incompatible | no (`third_party/unrar`) |
| Windows Template Library (WTL) | MS-PL | incompatible | no (`third_party/wtl`) |
| xnu | APSL-2.0 | incompatible | no (`third_party/crashpad/crashpad/third_party/xnu`) |

## Media codecs

The engine is built with CEF's official Linux arguments, which leave out
proprietary codecs. The decoders compiled into `libcef.so` are: VP8 and VP9
(libvpx), AV1 (dav1d), Opus, Vorbis, FLAC, MP3 and PCM (FFmpeg). The containers
are WebM/Matroska, MP4, Ogg, MP3, FLAC and WAV. H.264, H.265 and AAC are not
included, so MP4 files that use them do not play.

## All components (494)

| Component | License | Compatibility |
|-----------|---------|---------------|
| 2-dim General Purpose FFT (Fast Fourier/Cosine/Sine Transform) Package | Ooura 2-D FFT notice (use, copy and modify for any purpose; distribution granted for the original package only) | unclear |
| @bufbuild/protobuf | Apache-2.0 | compatible |
| @puppeteer/replay | Apache-2.0 | compatible |
| Abseil | Apache-2.0 | compatible |
| abseil | Apache-2.0 | compatible |
| Acorn, a tiny, fast JavaScript parser written in JavaScript. | MIT | compatible |
| adler2 | Apache-2.0 | compatible |
| aho-corasick | MIT | compatible |
| Alliance for Open Media Video Codec | BSD-2-Clause | compatible |
| Almost Native Graphics Layer Engine | BSD-3-Clause | compatible |
| Android Explicit Synchronization | Apache-2.0 | compatible |
| Android NDK | Apache-2.0, BSD-3-Clause, BSD-4-Clause and others | incompatible |
| Android Open Source Project - App Compat Library | Apache-2.0 | compatible |
| Android SDK | Apache-2.0 | compatible |
| android-jni-wrappers | Apache-2.0 | compatible |
| android_system_properties | Apache-2.0 | compatible |
| Anonymous Tokens | Apache-2.0 | compatible |
| Anti-Grain Geometry | AGG 2.3 permissive notice | compatible |
| antlr4rust | BSD-3-Clause | compatible |
| anyhow | Apache-2.0 | compatible |
| ARCore SDK | Apache-2.0 | compatible |
| ARCore SDK client library for Chrome | Apache-2.0 | compatible |
| ARM_NEON_2_x86_SSE | BSD-3-Clause | compatible |
| array-init | Apache-2.0 | compatible |
| autocfg | Apache-2.0 | compatible |
| AXE-CORE Accessibility Audit | LGPL-3.0-or-later, MPL-2.0 | compatible |
| base64 | Apache-2.0 | compatible |
| better_any | Apache-2.0 OR MIT (the entry points at the crate's LICENCE-Apache) | compatible |
| bit-set | Apache-2.0 | compatible |
| bit-vec | Apache-2.0 | compatible |
| bitflags | Apache-2.0 | compatible |
| Blackmagic DeckLink SDK - Mac | MIT | compatible |
| blink HTMLTokenizer | BSD-2-Clause | compatible |
| BoringSSL | Apache-2.0, BSD-3-Clause | compatible |
| BoringSSL | Apache-2.0, BSD-3-Clause | compatible |
| Braille Translation Library | LGPL-3.0-or-later | compatible |
| Brotli | MIT | compatible |
| bytemuck | Apache-2.0 | compatible |
| bytemuck_derive | Apache-2.0 | compatible |
| byteorder | MIT | compatible |
| byteorder-lite | MIT | compatible |
| bytes | MIT | compatible |
| C++ Big Interger Library | Public domain | compatible |
| C++ port of zxcvbn, an advanced password strength estimation library. | MIT | compatible |
| calendrical_calculations | Apache-2.0 | compatible |
| Cardboard SDK | Apache-2.0 | compatible |
| CastCore Publics | Apache-2.0 | compatible |
| CF | APSL-2.0 | incompatible |
| cfg-if | Apache-2.0 | compatible |
| Checked in build outputs generated on Windows. | BSD-3-Clause | compatible |
| ChromeOS Components | Apache-2.0 | compatible |
| ChromeVox | Apache-2.0 | compatible |
| Chromium OS system API | BSD-3-Clause | compatible |
| ChromiumUpdater | BSD-3-Clause | compatible |
| chrono | Apache-2.0, MIT | compatible |
| CityHash | MIT | compatible |
| Closure Library | Apache-2.0 | compatible |
| CodeMirror 5 | MIT | compatible |
| CodeMirror 6 | MIT | compatible |
| codespan-reporting | Apache-2.0 | compatible |
| Compact Encoding Detection | Apache-2.0 | compatible |
| Compact Language Detector v3 | Apache-2.0 | compatible |
| compiler-rt | Apache-2.0, MIT | compatible |
| Core ML Tools | BSD-3-Clause | compatible |
| core-foundation-sys | Apache-2.0 | compatible |
| core_maths | MIT | compatible |
| cpu_features | Apache-2.0, BSD-2-Clause | compatible |
| cpuinfo | BSD-2-Clause | compatible |
| CrabbyAvif - Library for decoding AVIF files. | Apache-2.0 | compatible |
| Crashpad | Apache-2.0 | compatible |
| CRC32C | BSD-3-Clause | compatible |
| crc32fast | Apache-2.0 | compatible |
| CSP Evaluator Core Library, a tool that allows developers to check if a Content Security Policy (CSP) serves as mitigation against XSS attacks | Apache-2.0 | compatible |
| cxx | Apache-2.0 | compatible |
| cxxbridge-flags | Apache-2.0 | compatible |
| cxxbridge-macro | Apache-2.0 | compatible |
| d3 | ISC | compatible |
| d3 | BSD-3-Clause | compatible |
| Darwin | APSL-2.0 | incompatible |
| Darwin configd | APSL-2.0 | incompatible |
| dav1d is an AV1 decoder :) | BSD-2-Clause | compatible |
| Dawn | Apache-2.0, BSD-3-Clause | compatible |
| Dependencies sourced from the upstream `chromium` repository | BSD-3-Clause | compatible |
| derivre | MIT | compatible |
| Devtools-Frontend | BSD-3-Clause | compatible |
| diplomat | Apache-2.0 | compatible |
| diplomat-runtime | Apache-2.0 | compatible |
| diplomat_core | Apache-2.0 | compatible |
| DirectX-Shader-Compiler | NCSA, MIT and others | compatible |
| displaydoc | Apache-2.0 | compatible |
| dom-distiller-js | Apache-2.0, BSD-3-Clause | compatible |
| dragonbox | Apache-2.0, MIT, BSL-1.0 | compatible |
| EasyList | GPL-3.0-or-later OR CC-BY-SA-3.0-or-later | compatible |
| EGL-Registry | Apache-2.0, MIT | compatible |
| Eigen | LGPL-3.0-or-later, MPL-2.0 | compatible |
| either | Apache-2.0 | compatible |
| Emoji Segmenter | Apache-2.0 | compatible |
| emoji-metadata | Apache-2.0 | compatible |
| equivalent | Apache-2.0 | compatible |
| etc1 | Apache-2.0 | compatible |
| Expat XML Parser | MIT | compatible |
| extended | MIT | compatible |
| FarmHash | MIT | compatible |
| fast_float | MIT | compatible |
| fdeflate | Apache-2.0 | compatible |
| federated-compute | Apache-2.0 | compatible |
| fend-core | MIT | compatible |
| ffmpeg | LGPL-2.1-or-later (built without --enable-gpl) | compatible |
| fft | Permissive notice (Mark Olesen) | compatible |
| Fiat-Crypto: Synthesizing Correct-by-Construction Code for Cryptographic Primitives | Apache-2.0 | compatible |
| FideltyFX Single Pass Downsampler | MIT | compatible |
| fixed_decimal | MIT, Unicode-3.0 | compatible |
| flac | BSD-3-Clause | compatible |
| FlatBuffers | Apache-2.0 | compatible |
| flate2 | Apache-2.0 | compatible |
| foldhash | Zlib | compatible |
| font-types | Apache-2.0 | compatible |
| fontconfig | MIT, Unicode-3.0, Public domain | compatible |
| FP16 | MIT | compatible |
| FreeType | IJG | compatible |
| FreeType | IJG | compatible |
| Fuchsia GN SDK | BSD-2-Clause | compatible |
| Fuse.js | Apache-2.0 | compatible |
| FXDiv | MIT | compatible |
| gemmlowp | Apache-2.0 | compatible |
| General Purpose FFT (Fast Fourier/Cosine/Sine Transform) Package | Ooura FFT permissive notice (use, copy, modify and distribute for any purpose) | compatible |
| getopt | Public domain | compatible |
| getrandom | Apache-2.0 | compatible |
| GifPlayer Animated GIF Library | Apache-2.0 | compatible |
| gl-matrix | MIT | compatible |
| Google Chrome Content Analysis Connector Agent SDK | BSD-3-Clause | compatible |
| Google Closure Library | Apache-2.0 | compatible |
| Google Double Conversion | BSD-3-Clause | compatible |
| Google Input Tools | Apache-2.0 | compatible |
| google-glog's symbolization library | BSD-3-Clause | compatible |
| googleapis | Apache-2.0 | compatible |
| Granite | MIT | compatible |
| Gregory Pietsch getopt | Public domain | compatible |
| grpc | Apache-2.0, LGPL-3.0-or-later, MPL-2.0, BSD-3-Clause | compatible |
| gtk | LGPL-2.0-or-later | compatible |
| harfbuzz | Old MIT | compatible |
| harfrust | MIT | compatible |
| hashbrown | Apache-2.0 | compatible |
| Headers for DirectX APIs. | MIT | compatible |
| Headers for WindowsAppsSDK | MIT | compatible |
| heck | Apache-2.0 | compatible |
| Highway: C++ library for SIMD | Apache-2.0 | compatible |
| Highway: C++ library for SIMD | Apache-2.0 | compatible |
| hmac-sha256 | ISC | compatible |
| hunspell | MPL-1.1 OR GPL-2.0-or-later OR LGPL-2.1-or-later (upstream tri-license) | compatible |
| hunspell dictionaries | Apache-2.0, LGPL-3.0-or-later, MPL-2.0, MIT | compatible |
| hyphenation-patterns | MIT, LGPL, MPL and others, per pattern file | compatible |
| IAccessible2 COM interfaces for accessibility | BSD-3-Clause | compatible |
| iamf_tools | Apache-2.0, BSD-3-Clause | compatible |
| iana-time-zone | Apache-2.0 | compatible |
| icu | BSD-3-Clause, MIT, Unicode-3.0, Public domain | compatible |
| icu_calendar | MIT, Unicode-3.0 | compatible |
| icu_calendar_data | MIT, Unicode-3.0 | compatible |
| icu_capi | MIT, Unicode-3.0 | compatible |
| icu_casemap | MIT, Unicode-3.0 | compatible |
| icu_casemap_data | MIT, Unicode-3.0 | compatible |
| icu_collections | MIT, Unicode-3.0 | compatible |
| icu_decimal | MIT, Unicode-3.0 | compatible |
| icu_decimal_data | MIT, Unicode-3.0 | compatible |
| icu_experimental | MIT, Unicode-3.0 | compatible |
| icu_experimental_data | MIT, Unicode-3.0 | compatible |
| icu_list | MIT, Unicode-3.0 | compatible |
| icu_list_data | MIT, Unicode-3.0 | compatible |
| icu_locale | MIT, Unicode-3.0 | compatible |
| icu_locale_core | MIT, Unicode-3.0 | compatible |
| icu_locale_data | MIT, Unicode-3.0 | compatible |
| icu_normalizer | MIT, Unicode-3.0 | compatible |
| icu_normalizer_data | MIT, Unicode-3.0 | compatible |
| icu_pattern | MIT, Unicode-3.0 | compatible |
| icu_plurals | MIT, Unicode-3.0 | compatible |
| icu_plurals_data | MIT, Unicode-3.0 | compatible |
| icu_properties | MIT, Unicode-3.0 | compatible |
| icu_properties_data | MIT, Unicode-3.0 | compatible |
| icu_provider | MIT, Unicode-3.0 | compatible |
| icu_provider_adapters | MIT, Unicode-3.0 | compatible |
| image | Apache-2.0 | compatible |
| Implementation of WebDriver BiDi standard | Apache-2.0 | compatible |
| In line A-law and u-law conversion routines | Public domain | compatible |
| incremental-font-transfer | Apache-2.0 | compatible |
| indexmap | Apache-2.0 | compatible |
| Ink | Apache-2.0 | compatible |
| inspector protocol | BSD-3-Clause | compatible |
| International Phone Number Library | Apache-2.0 | compatible |
| intl-messageformat | BSD-3-Clause | compatible |
| ipcz | BSD-3-Clause | compatible |
| ISimpleDOM COM interfaces for accessibility | MPL-1.1 OR GPL-2.0-or-later OR LGPL-2.1-or-later | compatible |
| itertools | Apache-2.0 | compatible |
| itoa | Apache-2.0 | compatible |
| ixdtf | MIT, Unicode-3.0 | compatible |
| JNI Zero | BSD-3-Clause | compatible |
| JNIPP | MIT | compatible |
| jpeg-encoder | Apache-2.0, IJG | compatible |
| jpeg-js | Apache-2.0, BSD-3-Clause | compatible |
| JSON for Modern C++ | MIT | compatible |
| json5 | MIT | compatible |
| jsoncpp | MIT, Public domain | compatible |
| JSZip | MIT OR GPL-3.0-or-later | compatible |
| jxl | BSD-3-Clause | compatible |
| jxl_macros | BSD-3-Clause | compatible |
| jxl_simd | BSD-3-Clause | compatible |
| jxl_transforms | BSD-3-Clause | compatible |
| Khronos header files | MIT | compatible |
| Kotlin Standard Library | Apache-2.0 | compatible |
| lazy_static | Apache-2.0 | compatible |
| legacy-javascript | Apache-2.0 | compatible |
| Lens Protos | BSD-3-Clause | compatible |
| LevelDB: A Fast Persistent Key-Value Store | BSD-3-Clause | compatible |
| libaddressinput | Apache-2.0 | compatible |
| libbrlapi | LGPL-2.1-or-later | compatible |
| libc | Apache-2.0 | compatible |
| libcxx | Apache-2.0, MIT | compatible |
| libcxxabi | Apache-2.0, MIT | compatible |
| libei | MIT | compatible |
| libgav1 | Apache-2.0 | compatible |
| libipp | BSD-3-Clause | compatible |
| libjingle XMPP and xmllite libraries | BSD-3-Clause | compatible |
| libjpeg-turbo | BSD-3-Clause, IJG | compatible |
| libm | Apache-2.0, MIT | compatible |
| libprotobuf-mutator | Apache-2.0 | compatible |
| libsecret | LGPL-2.1-or-later | compatible |
| libsrtp | BSD-3-Clause | compatible |
| Libtess2 | MIT | compatible |
| LibTIFF | libtiff permissive notice | compatible |
| libunwind | Apache-2.0, MIT | compatible |
| libusbx | LGPL-2.1-or-later | compatible |
| libutf | MIT, Unicode-3.0 | compatible |
| libvpx | BSD-3-Clause | compatible |
| libx11 | X11 | compatible |
| libxcb-keysyms | MIT | compatible |
| libxml | MIT | compatible |
| libxslt | MIT | compatible |
| libyuv | BSD-3-Clause | compatible |
| libzip | BSD-3-Clause | compatible |
| Lighthouse | Apache-2.0 | compatible |
| Lighthouse i18n.js | Apache-2.0 | compatible |
| linux-syscall-support | BSD-3-Clause | compatible |
| Lit | BSD-3-Clause | compatible |
| Lit | BSD-3-Clause | compatible |
| Lit | BSD-3-Clause | compatible |
| litemap | MIT, Unicode-3.0 | compatible |
| LiteRT | Apache-2.0 | compatible |
| Little CMS | MIT | compatible |
| llguidance | MIT | compatible |
| llvm-libc | Apache-2.0, MIT | compatible |
| lock_api | Apache-2.0 | compatible |
| log | Apache-2.0 | compatible |
| Lottie Web | MIT | compatible |
| lottie_ios | Apache-2.0 | compatible |
| LZMA SDK | Public domain | compatible |
| Mann-Whitney U Test | MIT | compatible |
| Marked | BSD-3-Clause, MIT | compatible |
| Material color utilities | Apache-2.0 | compatible |
| Material Web Components | Apache-2.0 | compatible |
| MediaController Android sample. | Apache-2.0 | compatible |
| MediaPipe | Apache-2.0 | compatible |
| Mediapipe Tasks Vision | Apache-2.0 | compatible |
| MediaStoreUtils Android sample. | Apache-2.0 | compatible |
| memchr | MIT | compatible |
| memo-map | Apache-2.0 | compatible |
| messageformat | Apache-2.0 | compatible |
| Metrics Protos | BSD-3-Clause | compatible |
| Microsoft Authentication Library for JavaScript (MSAL.js) for Browser-Based Single-Page Applications | MIT | compatible |
| Microsoft Edge WebView2 SDK | BSD-3-Clause | compatible |
| minigbm | BSD-3-Clause | compatible |
| minijinja | Apache-2.0 | compatible |
| miniz_oxide | Apache-2.0 | compatible |
| mitt | MIT | compatible |
| mitt | MIT | compatible |
| ml_dtypes | Apache-2.0 | compatible |
| modp base64 decoder | BSD-3-Clause | compatible |
| moxcms | Apache-2.0 | compatible |
| Mozilla Personal Security Manager | MPL-1.1 OR GPL-2.0-or-later OR LGPL-2.1-or-later | compatible |
| Mozilla Windows Cert code | LGPL-3.0-or-later, MPL-2.0 | compatible |
| murmur3 | Apache-2.0 | compatible |
| Nearby Connections Library | Apache-2.0 | compatible |
| Netscape Portable Runtime (NSPR) | LGPL-3.0-or-later, MPL-2.0 | compatible |
| num-bigint | Apache-2.0 | compatible |
| num-complex | Apache-2.0 | compatible |
| num-derive | Apache-2.0 | compatible |
| num-integer | Apache-2.0 | compatible |
| num-rational | Apache-2.0 | compatible |
| num-traits | Apache-2.0 | compatible |
| NVidia Control X Extension Library | MIT | compatible |
| oak | Apache-2.0 | compatible |
| Oboe.js | BSD-2-Clause | compatible |
| Omnibox Protos | BSD-3-Clause | compatible |
| once_cell | Apache-2.0 | compatible |
| One Euro Filter | BSD-3-Clause | compatible |
| Open Screen Protocol Library | BSD-3-Clause | compatible |
| OpenGL-Registry | Apache-2.0 | compatible |
| OpenH264 | BSD-2-Clause | compatible |
| OpenJPEG | BSD-2-Clause | compatible |
| OpenXR SDK | Apache-2.0 | compatible |
| opus | BSD-3-Clause | compatible |
| ordered-float | MIT | compatible |
| OTS (OpenType Sanitizer) | BSD-3-Clause | compatible |
| pako | MIT | compatible |
| parking_lot | Apache-2.0 | compatible |
| parking_lot_core | Apache-2.0 | compatible |
| parsel | MIT | compatible |
| Paul Hsieh's SuperFastHash | BSD-3-Clause | compatible |
| PDFium | Apache-2.0, BSD-3-Clause | compatible |
| Perfetto | Apache-2.0, BSD-3-Clause | compatible |
| PFFFT: a pretty fast FFT. | FFTPACK BSD-style notice | compatible |
| plasma-wayland-protocols | LGPL-2.1-or-later | compatible |
| png | Apache-2.0 | compatible |
| Polymer | BSD-3-Clause | compatible |
| Polymer | BSD-3-Clause | compatible |
| potential_utf | MIT, Unicode-3.0 | compatible |
| pprof | Apache-2.0 | compatible |
| primal-check | Apache-2.0 | compatible |
| Private Join and Compute subset | Apache-2.0 | compatible |
| proc-macro2 | Apache-2.0 | compatible |
| Protected Content Interface for libva | MIT | compatible |
| Protocol Buffers | BSD-3-Clause | compatible |
| Protocol Buffers (javascript) | BSD-3-Clause | compatible |
| protodatastore-cpp | Apache-2.0 | compatible |
| PSM (Private Set Membership) client side | Apache-2.0 | compatible |
| pthreadpool | BSD-2-Clause | compatible |
| Public Khronos WebGL Conformance Tests repository | MIT | compatible |
| Puffin deterministic deflate recompressor | BSD-3-Clause | compatible |
| Puppeteer Core | Apache-2.0 | compatible |
| pxfm | Apache-2.0 | compatible |
| pybind11 | BSD-3-Clause | compatible |
| qr_code | Apache-2.0 | compatible |
| QUICHE | BSD-3-Clause | compatible |
| quote | Apache-2.0 | compatible |
| rapidhash | BSD-2-Clause | compatible |
| re2 - an efficient, principled regular expression library | BSD-3-Clause | compatible |
| read-fonts | Apache-2.0 | compatible |
| readability | Apache-2.0 | compatible |
| Recurrent neural network for audio noise reduction | BSD-3-Clause | compatible |
| ref-cast | Apache-2.0 | compatible |
| ref-cast-impl | Apache-2.0 | compatible |
| regex-automata | Apache-2.0 | compatible |
| regex-lite | Apache-2.0 | compatible |
| regex-syntax | Apache-2.0 | compatible |
| resb | MIT, Unicode-3.0 | compatible |
| rjsmin | Apache-2.0 | compatible |
| rustfft | Apache-2.0 | compatible |
| rustversion | Apache-2.0 | compatible |
| rxjs | Apache-2.0 | compatible |
| ryu | Apache-2.0 | compatible |
| scopeguard | Apache-2.0 | compatible |
| ScreenAI Library | Apache-2.0, BSD-4-Clause and others (a library downloaded at run time) | incompatible |
| Search Engines resources | BSD-3-Clause | compatible |
| Secure Message | Apache-2.0 | compatible |
| Selenium Atoms | Apache-2.0, MIT | compatible |
| Sentencepiece | Apache-2.0, BSD-3-Clause, MIT | compatible |
| serde | Apache-2.0 | compatible |
| serde_core | Apache-2.0 | compatible |
| serde_derive | Apache-2.0 | compatible |
| serde_json | Apache-2.0 | compatible |
| serde_json_lenient | Apache-2.0 | compatible |
| Sframe | BSD-2-Clause, MIT | compatible |
| sfv | Apache-2.0 | compatible |
| shared-brotli-patch-decoder | Apache-2.0 | compatible |
| simd-adler32 | MIT | compatible |
| simdutf unicode transcoder | MIT | compatible |
| Simple Homomorphic Encryption Library with Lattices | Apache-2.0 | compatible |
| simple-dns | MIT | compatible |
| simplejson | MIT | compatible |
| Sizzle | MIT | compatible |
| skera | Apache-2.0 | compatible |
| Skia | BSD-3-Clause | compatible |
| skrifa | Apache-2.0 | compatible |
| smallvec | Apache-2.0 | compatible |
| SMHasher | MIT, Public domain | compatible |
| Snappy: A fast compressor/decompressor | BSD-3-Clause, CC-BY-4.0, Public domain | compatible |
| source-map-scopes-codec | BSD-3-Clause | compatible |
| Speech Dispatcher | LGPL-2.1-or-later | compatible |
| Speech Rule Engine | Apache-2.0 | compatible |
| SPIR-V Headers | Apache-2.0 | compatible |
| SPIR-V Tools | Apache-2.0 | compatible |
| SPIRV-Headers | MIT, CC-BY-4.0, Public domain | compatible |
| SPIRV-Tools | Apache-2.0 | compatible |
| spl sqrt floor | Public domain | compatible |
| sqlite | Public domain | compatible |
| stable_deref_trait | Apache-2.0 | compatible |
| static_assertions | Apache-2.0 | compatible |
| strck | MIT | compatible |
| strength_reduce | Apache-2.0 | compatible |
| strum | MIT | compatible |
| strum_macros | MIT | compatible |
| subtle | BSD-3-Clause | compatible |
| SwiftShader | Apache-2.0 | compatible |
| symphonia | LGPL-3.0-or-later, MPL-2.0 | compatible |
| symphonia-bundle-flac | LGPL-3.0-or-later, MPL-2.0 | compatible |
| symphonia-bundle-mp3 | LGPL-3.0-or-later, MPL-2.0 | compatible |
| symphonia-codec-pcm | LGPL-3.0-or-later, MPL-2.0 | compatible |
| symphonia-codec-vorbis | LGPL-3.0-or-later, MPL-2.0 | compatible |
| symphonia-common | LGPL-3.0-or-later, MPL-2.0 | compatible |
| symphonia-core | LGPL-3.0-or-later, MPL-2.0 | compatible |
| symphonia-format-isomp4 | LGPL-3.0-or-later, MPL-2.0 | compatible |
| symphonia-format-mkv | LGPL-3.0-or-later, MPL-2.0 | compatible |
| symphonia-format-ogg | LGPL-3.0-or-later, MPL-2.0 | compatible |
| symphonia-format-riff | LGPL-3.0-or-later, MPL-2.0 | compatible |
| symphonia-metadata | LGPL-3.0-or-later, MPL-2.0 | compatible |
| syn | Apache-2.0 | compatible |
| synstructure | MIT | compatible |
| Tamachiyomi | MIT | compatible |
| temporal_capi | Apache-2.0 | compatible |
| temporal_rs | Apache-2.0 | compatible |
| TensorFlow Lite | Apache-2.0 | compatible |
| TensorFlow Lite Support | Apache-2.0 | compatible |
| TensorFlow Models | Apache-2.0 | compatible |
| TensorFlow Text | Apache-2.0 | compatible |
| tensorflow-federated | Apache-2.0 | compatible |
| termcolor | MIT | compatible |
| Text Fragments Polyfill | Apache-2.0 | compatible |
| The Chromium Project | BSD-3-Clause | compatible |
| The Diff Match and Patch libraries offer robust algorithms to perform the operations required for synchronizing plain text. | Apache-2.0 | compatible |
| The ITU G.722 codec, encode and decode part. | Public domain | compatible |
| The ruy matrix multiplication library | Apache-2.0 | compatible |
| The USB ID Repository | BSD-3-Clause | compatible |
| third-party-web | MIT | compatible |
| thiserror | Apache-2.0 | compatible |
| thiserror-impl | Apache-2.0 | compatible |
| timezone_provider | Apache-2.0 | compatible |
| Tiny CBOR | MIT | compatible |
| tinystr | MIT, Unicode-3.0 | compatible |
| toktrie | MIT | compatible |
| transpose | Apache-2.0 | compatible |
| typed-arena | MIT | compatible |
| typed-path | Apache-2.0 | compatible |
| UKey2 | Apache-2.0 | compatible |
| Unicode Common Locale Data Repository | MIT, Unicode-3.0 | compatible |
| unicode-ident | Apache-2.0, MIT, Unicode-3.0 | compatible |
| unicode-width | Apache-2.0 | compatible |
| UnRAR source for decompressing .RAR and other files. | UnRAR license (freeware; forbids using the code to re-create the RAR compression algorithm) | incompatible |
| URI Template Parser | Apache-2.0 | compatible |
| URL Pattern Library | MIT | compatible |
| url_parse | BSD-3-Clause, with MPL-1.1 OR GPL-2.0-or-later OR LGPL-2.1-or-later parts | compatible |
| utf16_iter | Apache-2.0 | compatible |
| utf8_iter | Apache-2.0 | compatible |
| uuid | Apache-2.0 | compatible |
| v4l-utils | LGPL-2.1-or-later | compatible |
| V8 fork of fdlibm | Sun fdlibm permissive notice | compatible |
| V8 JavaScript Engine | BSD-3-Clause | compatible |
| Volk Meta loader for Vulkan API | MIT | compatible |
| Vulkan API headers | Apache-2.0 | compatible |
| Vulkan Deps | BSD-3-Clause | compatible |
| Vulkan Loader Components | Apache-2.0 | compatible |
| VulkanMemoryAllocator | MIT | compatible |
| Wasmparser | Apache-2.0 | compatible |
| wayland | MIT | compatible |
| wayland-protocols | MIT | compatible |
| Web Vitals | Apache-2.0 | compatible |
| WebKit | BSD-2-Clause, LGPL-2.0-or-later | compatible |
| WebM container parser and writer. | BSD-3-Clause | compatible |
| WebP image encoder/decoder | BSD-3-Clause | compatible |
| WebRTC | BSD-3-Clause | compatible |
| Wicked Good XPath | MIT | compatible |
| winapi-util | MIT | compatible |
| Windows Template Library (WTL) | MS-PL | incompatible |
| windows-link | Apache-2.0 | compatible |
| windows-sys | Apache-2.0 | compatible |
| windows-targets | Apache-2.0 | compatible |
| windows_aarch64_msvc | Apache-2.0 | compatible |
| windows_i686_msvc | Apache-2.0 | compatible |
| windows_x86_64_msvc | Apache-2.0 | compatible |
| woff2 | MIT | compatible |
| write-fonts | Apache-2.0 | compatible |
| write16 | Apache-2.0 | compatible |
| writeable | MIT, Unicode-3.0 | compatible |
| Wuffs (Wrangling Untrusted File Formats Safely) | Apache-2.0, MIT | compatible |
| x11proto | X11 | compatible |
| xdg-user-dirs | MIT | compatible |
| xml | MIT | compatible |
| XNNPACK | BSD-3-Clause | compatible |
| xnu | APSL-2.0 | incompatible |
| xxHash | BSD-2-Clause | compatible |
| yoke | MIT, Unicode-3.0 | compatible |
| yoke-derive | MIT, Unicode-3.0 | compatible |
| zerofrom | MIT, Unicode-3.0 | compatible |
| zerofrom-derive | MIT, Unicode-3.0 | compatible |
| zeroize | Apache-2.0 | compatible |
| zeroize_derive | Apache-2.0 | compatible |
| zerotrie | MIT, Unicode-3.0 | compatible |
| zerovec | MIT, Unicode-3.0 | compatible |
| zerovec-derive | MIT, Unicode-3.0 | compatible |
| zip | MIT | compatible |
| zlib | Zlib | compatible |
| zmij | MIT | compatible |
| zod | MIT | compatible |
| zoneinfo64 | MIT, Unicode-3.0 | compatible |
| Zstandard | BSD-3-Clause | compatible |
| zune-core | Apache-2.0 | compatible |
| zune-jpeg | Apache-2.0 | compatible |
