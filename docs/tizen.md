# Samsung Tizen TV

Decision for issue 2009. Status: stopped at a design. The Rust route needs a C++ shim and a toolchain pairing that nobody has shown to work, so the user decides before any `hwmedia-tizen` crate is written. Nothing here was run on a TV. Sources were read on 6 Dec from developer.samsung.com and the two sample repos.

## Facts read

| Fact | Source |
| --- | --- |
| Web engine per model year: 2020 Tizen 5.5 Chromium M69, 2021 Tizen 6.0 M76, 2022 Tizen 6.5 M85, 2023 Tizen 7.0 M94, 2024 Tizen 8.0 M108, 2025 Tizen 9.0 M120, 2026 Tizen 10.0 M130 | Web Engine Specifications page |
| The Multimedia table of that page lists MSE, EME, VP9, Web Audio. It has no WebCodecs row | same page |
| WebAssembly runs from Tizen 5.5 (2020 models) | WebAssembly overview |
| The WASM Player API is C++: `samsung::wasm::ElementaryMediaStreamSource`, `ElementaryMediaTrack`, `samsung::html::HTMLMediaElement`, with `std::make_unique` and virtual listener classes (`ElementaryMediaStreamSourceListener`, `ElementaryMediaTrackListener`, `HTMLMediaElementListener`) | Using Tizen WASM Player |
| Modes: `LatencyMode::kNormal`, `kLow`, `kUltraLow`; `RenderingMode::kMediaElement`, `kVideoTexture`. One video track and one audio track per source. Track config carries a mime type with codecs, extradata and `DecodingMode::kHardware` | same |
| Build needs the Samsung Emscripten fork, newest release 1.39.4.7 (Dec 2021), Linux zip 213 MB | Download page |
| Licences: `moonlight-chrome` is GPL 3 (LICENSE file, 35 KB, GPL text). `WebAssemblyDemos` has no licence file in its listing | GitHub |

## Which Tizen can use what

| Model year | Tizen | Chromium | (a) hwmedia::web WebCodecs | (b) WASM Player | (c) neither |
| --- | --- | --- | --- | --- | --- |
| 2026 | 10.0 | M130 | Engine could have it, unverified on device | Yes | no |
| 2025 | 9.0 | M120 | Engine could have it, unverified on device | Yes | no |
| 2024 | 8.0 | M108 | Engine could have it, unverified on device | Yes | no |
| 2023 | 7.0 | M94 | Engine is the first with WebCodecs upstream, unverified on device | Yes | no |
| 2020 to 2022 | 5.5 to 6.5 | M69 to M85 | No, the engine predates WebCodecs | Yes | no |
| 2019 and older | 5.0 and older | M63 and older | No | No, no WebAssembly | yes |

Reading of the table:

- (a) rests on upstream Chromium history only. Samsung's own feature tables do not list WebCodecs, and a TV browser can ship a Chromium without a feature or without the hardware path behind it. WebCodecs on a TV may also decode in software, which the vision forbids, so `isConfigSupported` alone cannot prove hardware. Treat (a) as unknown until a tester runs a probe page on a 2023 to 2026 TV.
- (b) is the only path documented to decode in the platform pipeline for 2020 to 2022 models.
- Both paths are browser side. Neither gives native C access.

## What the crate would compile to

- `wasm32-unknown-unknown` with wasm-bindgen, as `hwmedia::web` does, cannot see the WASM Player. The player is not a JavaScript API. It is C++ classes in Samsung's emscripten headers that talk to the platform through a Samsung patched emscripten runtime.
- `wasm32-unknown-emscripten` is the Rust target that could link against that runtime. It is Tier 2 without host tools, and a rustc release expects a recent emscripten (3.1 series) because the LLVM versions must agree. Samsung's fork is 1.39.4.7 from an LLVM of 2020. Whether a current rustc can link objects with that fork was not tried and is likely to fail. This is the main risk.
- Even with a working pairing, the API has no C ABI. Rust cannot call `std::make_unique`, virtual listeners or C++ classes through `extern "C"`. A C++ shim with C functions and C callbacks, compiled by the Samsung emscripten, is required. This is the "not viable without a C shim" case in the issue, so we stop here.

## Mapping onto the hwmedia contract if it were built

- Presented kind with the media element target: `Open` and `AddTrack` map to configure, submitted chunks map to `AppendPacket`, flush and reset map to the track and source operations. Poll would drain a queue filled by the listener callbacks, like D9.
- `RenderingMode::kVideoTexture` is the one Samsung path that can hand a frame to the app as a GL texture. It is also the one that needs the shim and cannot be proved without a TV.
- Probe: the track config validation static methods added in 1.39.4.7 (`ElementaryMediaTrack`) would feed `Capabilities`. They exist "on platforms that support it", so a device may answer nothing.
- Low latency modes: the app owns the clock, no B frames, limited operations. Normal mode: the platform owns the clock.

## Options for the user

1. Stop. Document Tizen as unsupported. Cost nothing.
2. Path (a) only: no new crate. Run the existing web backend's probe on a real 2023 or newer TV, then record the result here. Needs a tester with a TV.
3. Path (b): a separate `hwmedia-tizen` made of a small C++ shim built with Samsung's emscripten 1.39.4.7, and a Rust side on `wasm32-unknown-emscripten` only if a rustc old enough (about 1.45 era, far below the crate's `rust-version` of 1.80) links with it. The realistic form is a JavaScript or C++ app that owns the shim and a Rust crate that does not link to Samsung's runtime. That breaks the one Rust API goal for this platform. A fake of the player for CI is only worth building once this form is chosen, because the fake must mirror the shim's C functions.

Recommendation: option 2 first, since it costs one test run and may cover 2023 and newer models. Decide on option 3 after seeing whether 2020 to 2022 models matter.

## Verified and not verified

Verified: reading of Samsung's pages and licences listed above.

Not verified, because no Samsung TV is available and no Samsung SDK was installed (nothing was installed, nothing was written outside the repo):

- WebCodecs presence or hardware decode on any Tizen TV.
- Any WASM Player call, each latency mode, DRM, the GL video texture.
- Whether rustc links with Samsung's emscripten fork.
- A fake player test run. None was written, since the shim shape is undecided.

## How a tester would check path (a)

No `.wgt` is shipped, because there is no test page yet. When one exists, packaging on a Linux host with Tizen Studio installed under a user directory goes as follows. The TV must be in Developer Mode with the host IP set.

```sh
sdb connect TV_IP
sdb devices
tizen certificate -a me -p PASSWORD -f author
tizen security-profiles add -n me -a ~/tizen-studio-data/keystore/author/author.p12 -p PASSWORD
tizen package -t wgt -s me -- ./probe-app
tizen install -n probe.wgt -t TV_NAME
tizen run -p APP_ID -t TV_NAME
sdb -s TV_IP:26101 dlog
```

`probe-app` would hold `config.xml` (profile `tv-samsung`), an `index.html` and the built `hwmedia::web` wasm that prints the result of `VideoDecoder.isConfigSupported` for H.264, HEVC, VP9 and AV1 plus whether `typeof VideoDecoder` is defined.
