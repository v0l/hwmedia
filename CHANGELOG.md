# Changelog

All notable changes to this project are listed here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project follows [Semantic Versioning](https://semver.org/).

## [Unreleased]

## [0.2.0] - 2026-12-21

### Added

- Audio output readers that say which bitstream formats a sink really takes: Linux (ALSA ELD and the DRM EDID, plus PipeWire and bluez profiles behind the default `pipewire` feature with a time budget given by the caller), Android, Windows (WASAPI), Apple (CoreAudio) and webOS. `cargo run --example sink` prints them.
- An encoder probe, `EncodeProbe::for_config`, that lists every encoder for a size and frame rate in preference order with its limits and a measured frames per second, or the reason it was rejected. `cargo run --example encoder_probe` prints it.
- Stateless V4L2 HEVC decode through the request API, with the capture pool sized from the stream, a GPU de-tile of Raspberry Pi SAND frames and a DMABuf import probe.
- Vulkan video decode of H.264, HEVC and AV1 (Main, 8 bit 4:2:0) into wgpu, with capability reporting for the Vulkan video decode queue.
- `NvidiaBackend::wgpu_bridge`: hands Native CUDA frames to a wgpu Vulkan device through a pool of imported plane pairs, with a pinned CPU fallback and per route counters.
- Device identity on frames and in capabilities, so a caller can tell which adapter produced a frame. Apple frames say their device is unknown.
- An LG webOS route through the Starfish pipeline, with AC3 and EAC3 audio, HDR metadata and capabilities read from the TV.
- A publish dry run job, a Windows examples check and a release workflow in CI.

### Changed

- NVIDIA instance limits are measured on the first open that needs one, not in the capability probe, so `examples/caps` is quick again.
- VA-API surface syncs are bounded by `VideoDecoderConfig::sync_timeout`, and the NVIDIA VA-API driver is refused when another GPU context of the process or a narrowed CUDA device list would make it hang.
- The V4L2 decoder asks for the two plane NM12 format first, which fixes wrong chroma on LG TVs.
- Linux audio and image opens answer `Unsupported` with a reason.
- Hardware tests on Windows and the Apple ProRes tests print a skip reason and return when the capability probe lists no hardware path, so hosted runners without a GPU or encoder pass honestly.
- The Apple probe lists ProRes decode only when a hardware decode session really opens.
- The `windows` crate is built with `Win32_Security`.

## [0.1.0] - 2026-12-07

First release. One crate, `hwmedia`, that finds the backend for the machine at run time and offers one submit and poll API for video, audio and image encode and decode.

### Added

- The core API: configure an instance, submit chunks, poll for events, flush and reset. Queues are bounded, nothing blocks and output is owned by the caller.
- Honest capability queries per codec, profile and size. A machine without a hardware path answers with an error that names the layer that refused. There is no software codec and no silent fallback.
- Backends, picked automatically for the target:
  - Apple (iOS and macOS): VideoToolbox, AudioToolbox and ImageIO.
  - Android: MediaCodec and the NDK image decoder, with AHardwareBuffer output and tunneled output on Android TV.
  - Windows: Media Foundation and WIC, with shared D3D11 handle output.
  - Linux: NVIDIA NVDEC and NVENC, VA-API for H.264, HEVC, VP9 and AV1 decode (8 and 10 bit), V4L2 stateful decoders and LG webOS NDL, probed and merged at run time.
  - Web: browser WebCodecs, including VideoFrame import.
- Zero copy import of decoded frames into wgpu through Vulkan DMABuf, Metal, D3D12 and the browser, behind the `wgpu` feature.
- The shared conformance suite behind the `conformance` feature, which also runs against a fake backend on every platform.

### Verified on real hardware

- NVDEC and NVENC on an RTX PRO 6000.
- VideoToolbox and the Metal import on an M1 Pro.
- Media Foundation on an RTX 2060.
- VA-API on an Intel UHD 770.
- WebCodecs in headless Chrome.
- MediaCodec on an emulator only.
- webOS and V4L2 are not verified on a TV.

[Unreleased]: https://github.com/v0l/hwmedia/compare/v0.2.0...HEAD
[0.2.0]: https://github.com/v0l/hwmedia/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/v0l/hwmedia/releases/tag/v0.1.0
