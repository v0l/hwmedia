# Changelog

All notable changes to this project are listed here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project follows [Semantic Versioning](https://semver.org/).

## [Unreleased]

### Added

- NVIDIA 4:2:2 decode and encode (H.264 and HEVC, 8 and 10 bit) with the new `PixelFormat::Nv16` and the existing `PixelFormat::P210`, and NVENC H.264 10 bit encode, where the GPU reports them (Blackwell). Encoding H.264 10 bit needs a driver with NVENC 13.0.
- `import_to_wgpu` takes Windows D3D11 NV12 and P010 shared frames on a wgpu Vulkan device with `VULKAN_EXTERNAL_MEMORY_WIN32`. The two planes are copied apart on the GPU first, and `device_identity` reports the adapter LUID there.
- V4L2 stateful H.264 encode (Raspberry Pi 4) from CPU NV12 frames, VBR and CBR. The Pi firmware starts CBR with Baseline profile only, so with no profile asked the highest profile that starts is used.
- VideoToolbox VP9 hardware decode, 8 and 10 bit 4:2:0, where the machine has it.
- `CodecCaps::max_short_side` and `EncoderLimits::max_short_side` (0 means no extra limit) for hardware whose size limit is not a box.
- The stateful V4L2 decoder gives `OutputPreference::Native` DMABuf frames (linear NV12) and lists H.264 and HEVC profiles and max level.

### Changed

- VideoToolbox decodes ProRes 422 to `PixelFormat::P210` with full chroma, no longer P010.

### Fixed

- A native frame from the Windows decoder is handed out only after its GPU copy has finished, so another device no longer reads an empty or half written texture.
- The stateful V4L2 decoder reports colour from the SPS, sends `FormatChanged` only for sizes that carry pictures, refuses a stream larger than the device takes, and fails a stream the driver gives no picture for after 5 s.
- H.264 colour primaries and transfer are read from the SPS on VA-API and Vulkan Video, and HEVC ones on every Linux backend.
- VideoToolbox HEVC takes shapes up to 16384 on the long edge and 8192 on the short one, in both orientations, instead of stopping at 8192x8192.
- VideoToolbox answers `Unsupported` for chroma it cannot deliver (4:2:2 and 4:4:4 streams, ProRes 4444) instead of downsampling it.
- The stateful V4L2 decoder no longer loses frames around a resolution change or after `reset()`, which now reopens the device.

## [0.3.1] - 2026-12-31

### Added

- A support table in the README: what was tested on which machine, per codec and direction.
- `hwmedia::convert`, the CPU RGBA and NV12 conversions, is listed in the documentation.
- VA-API encodes HEVC Main10 and VP9 profiles 0 and 2. 10 bit encoders take P010 frames.
- JPEG image decode and encode through VA-API. Decode covers baseline 4:2:0, 4:2:2, 4:4:0, 4:4:4, 4:1:1 and greyscale to Rgba8 or Nv12; progressive is `Unsupported`. Encode writes baseline 4:2:0 from Rgba8 or Nv12. Nv12 output is BT.601 full range.

### Changed

- The `linux_probe` example is now `codec_probe`. It decodes and encodes files through VA-API on Linux and the platform backend elsewhere, and through NVDEC and NVENC with `--nvidia`. It lives in the repository only.

### Fixed

- Windows lists a WebP, AVIF or HEIC decoder only when WIC really decodes a small test picture. A registered codec that cannot start was listed before.
- Media Foundation decodes 10 bit HEVC. It was listed, but every open was refused.
- Media Foundation encoders apply the rate control mode and bitrate. CBR, VBR and constant quality all gave the same output before.
- Dropping an NVIDIA Media Foundation encoder keeps it alive briefly for its late work items, which crashed the process now and then.
- Media Foundation reports a full NVIDIA encoder as `ResourceLimit`, not `Platform`.
- Closing or dropping a Media Foundation codec returns after at most 8 seconds when the driver never answers. It blocked for good before.
- Media Foundation answers `Unsupported` for a stream that is not 4:2:0 or not of the opened bit depth, which hung the decoder, and for an encode size the hardware refuses.
- The AAC decoder on Windows lists every sample rate it takes, not only 48 kHz, and follows a format change in the stream.
- NVDEC no longer scales cropped streams such as 1920x1080 to the coded size.
- NVENC takes CUDA frames on driver 595.
- NVIDIA sizes below the hardware minimum, odd 4:2:0 encode sizes and odd VP8 sizes answer `Unsupported`.
- NVDEC answers `Unsupported` when the stream bit depth does not fit the CPU format asked for, instead of delivering the other format.
- NVDEC keeps the last chroma sample of each row for odd widths.
- The CUDA to wgpu zero copy bridge no longer shows an empty or partly wrong chroma plane when several bridges run at once. Vulkan now allocates the plane memory and CUDA imports it.
- VideoToolbox lists H.264 High 10 decode where the hardware has it.
- VideoToolbox offers the square and portrait sizes the hardware takes (H.264 to 4096x4096, HEVC to 8192x8192 on M1), not only 16:9 ones.
- VideoToolbox answers `Unsupported`, not a platform error, for a stream or size it has no hardware decoder session for.
- Importing a P010 frame into a Metal device without `TEXTURE_FORMAT_16BIT_NORM` answers `Unsupported` instead of panicking.
- On Firefox a `prefer-hardware` video codec is `Unverified`, not `Hardware`, because Firefox answers yes without looking at the hardware.
- Firefox imports a browser `VideoFrame` into wgpu through an `OffscreenCanvas`, since its WebGPU does not take a `VideoFrame`.
- Android AV1 and VP9 key chunks no longer start with the codec config record, which made AV1 streams undecodable.
- VA-API answers `Unsupported`, not a platform error, for a size, profile or format the driver refuses, such as a tiny encode on Intel.
- `V4l2Backend::probe` offers every decoder node, so a Raspberry Pi 4 lists both H.264 and HEVC, with the HEVC size limit read from the driver.
- The Raspberry Pi 4 H.264 decoder is listed as hardware.
- The stateful V4L2 decoder answers `Unsupported` for 10 bit and 4:4:4 streams instead of returning wrong pixels or stalling.
- `probe_video_encoder` feeds a 10 bit config P010 frames instead of NV12.
- Opening an NVIDIA decoder or encoder no longer measures the instance limit, which hung concurrent opens for minutes. The driver's own refusal is reported as `ResourceLimit`. `NvidiaBackend::limits` still measures when asked.

## [0.3.0] - 2026-12-30

### Added

- VA-API decodes AV1, HEVC Main10 and VP9 profile 2. 10 bit streams come out as P010.
- P010 DMABufs import into wgpu on Vulkan, and `NvidiaBackend::wgpu_bridge` takes P010 CUDA frames as well as NV12.
- `picture_size` reads the frame size from an H.264 or HEVC parameter set.
- webOS reads the sound output over the luna bus, with `luna-send` as the fallback. `SoundReading::route` says which one answered.
- A release creates the GitHub release from this file once the tag checks pass.

### Changed

- Breaking: `vaapi::ProbedConfig` has a new `dmabuf_formats` field and `webos::device::SoundReading` has a new `route` field, so code that builds either with a struct literal must set it.
- VA-API decode capabilities list only the formats the driver can export as DMABuf.
- VA-API and V4L2 decoders answer `Unsupported` when the requested CPU pixel format does not match the bit depth of the stream.
- The encoder probe no longer counts the time spent making test frames against its budget or its measured frames per second.
- One VA display is opened per render node and kept for the life of the process.
- When no CUDA device matches the target, the error names each device that would not open and why.

### Fixed

- VA-API HEVC encode gives the right visible size on radeonsi: the coded size is aligned to the coding tree unit.
- webOS no longer pushes audio late when some of it starts before the first video timestamp.
- webOS audio decoders open without holding the Starfish session lock.
- webOS finds the luna service library on TVs that only ship `libluna-service2.so.3`.
- WASAPI sink recordings replace endpoint ids with placeholders.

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

[Unreleased]: https://github.com/v0l/hwmedia/compare/v0.3.1...HEAD
[0.3.1]: https://github.com/v0l/hwmedia/compare/v0.3.0...v0.3.1
[0.3.0]: https://github.com/v0l/hwmedia/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/v0l/hwmedia/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/v0l/hwmedia/releases/tag/v0.1.0
