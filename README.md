# hwmedia

Hardware media encode and decode for Rust: video, audio and images behind one small API on Windows, Linux, macOS, iOS, Android, the web and LG webOS.

You depend on `hwmedia` alone. It finds the backend for the machine at run time. The API has one shape for every codec and every platform: configure an instance, submit chunks, poll for events, flush and reset. Nothing blocks, queues are bounded, and output is owned by the caller. A capability query tells you what the machine really does in hardware. If there is no hardware path the answer is an error that names the layer that refused. There is no software codec and no silent fallback.

Not in scope: demuxing, containers, network transport, playback clocks, audio output, rendering, cameras and screen capture. The application owns those.

## Example

```rust
fn main() {
    let backend = hwmedia::backend();
    print!("{}", backend.capabilities().table());
}
```

Run it with `cargo run --example caps`. Each row names the codec, the implementation (`Hardware`, `NotHardware` or `Unverified`) and the provider that serves it.

`backend.probe_video_encoder(&config, Some(EncodeProbe::for_config(&config, budget)))` lists every encoder for a size and frame rate in preference order, with its limits, a measured frames per second from a short synthetic encode, or the reason it was rejected (`NotPresent`, `Unsupported`, `DriverRefuses`, `TooSlow`). The probe encodes one second of frames and the caller gives the time budget it will wait; a probe over budget is `TooSlow` with both times named. Try it with `cargo run --example encoder_probe -- h264 1920 1080 60 10000`.

## Backends

| Platform | Backend | Module |
| --- | --- | --- |
| iOS, macOS | VideoToolbox, AudioToolbox, ImageIO | `hwmedia::apple` |
| Android | MediaCodec and the NDK image decoder | `hwmedia::android` |
| Windows | Media Foundation and WIC | `hwmedia::windows` |
| Linux | NVIDIA NVDEC and NVENC, then VA-API, then V4L2 decoders (stateful, and stateless HEVC), then LG webOS (NDL and Starfish) | `hwmedia::nvidia`, `hwmedia::vaapi`, `hwmedia::v4l2`, `hwmedia::webos` |
| Linux with wgpu | Vulkan video decode into wgpu | `hwmedia::vkvideo` |
| Web | Browser WebCodecs | `hwmedia::web` |

`hwmedia::backend()` picks the one for the target. On Linux it probes each implementation, merges what they report, and routes an open call to the implementation that has hardware support for that codec, profile and size. Libraries are loaded at run time, so a machine without them reports nothing and every open answers `NoHardware`. A path that has not been verified as hardware is listed as `Unverified` and is only used when the config sets `allow_not_hardware`.

`cargo run --example sink` reads which audio outputs the machine has and which bitstream formats each one accepts.

## Features

| Feature | Default | Effect |
| --- | --- | --- |
| `nvidia` | on | NVDEC and NVENC on 64 bit Linux |
| `vaapi` | on | VA-API on Linux |
| `v4l2` | on | V4L2 stateful decoders on Linux |
| `webos` | on | LG webOS on Linux |
| `pipewire` | on | PipeWire and bluez profiles in the audio output reader on Linux |
| `wgpu` | off | Import decoded frames into wgpu, and Vulkan video decode on Linux |
| `conformance` | off | The shared conformance suite used by the tests |

A build with a feature off compiles and its capabilities are not listed. Platform dependencies only build on their platform.

## Tests

```sh
cargo test --workspace --all-features
```

Most tests live in the repository, not in the published crate, and the large fixtures stay out of it too. Hardware tests need the hardware and a switch: `HWMEDIA_GPU_TESTS=1` for NVIDIA, `HWMEDIA_VAAPI_TESTS=1` for VA-API. On Debian, AV1 decode on an Intel GPU needs `intel-media-va-driver-non-free`.

## Release

A release is `cargo publish` from a clean checkout of the tagged commit plus the tag push; the tag run checks the version, the CHANGELOG section and a publish dry run, reports whether crates.io has the version, and creates the GitHub release from the CHANGELOG notes.

## Help

Open an issue at https://github.com/v0l/hwmedia/issues.

## Licence

MIT OR Apache-2.0, at your option.
