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
| Linux | NVIDIA NVDEC and NVENC, then VA-API, then V4L2 (stateful decoders, stateless HEVC, stateful H.264 encoders), then LG webOS (NDL and Starfish) | `hwmedia::nvidia`, `hwmedia::vaapi`, `hwmedia::v4l2`, `hwmedia::webos` |
| Linux with wgpu | Vulkan video decode into wgpu | `hwmedia::vkvideo` |
| Web | Browser WebCodecs | `hwmedia::web` |

`hwmedia::backend()` picks the one for the target. On Linux it probes each implementation, merges what they report, and routes an open call to the implementation that has hardware support for that codec, profile and size. Libraries are loaded at run time, so a machine without them reports nothing and every open answers `NoHardware`. A path that has not been verified as hardware is listed as `Unverified` and is only used when the config sets `allow_not_hardware`.

`cargo run --example sink` reads which audio outputs the machine has and which bitstream formats each one accepts.

## Support

What was run, and on what, for 0.3.1. The capability query on your machine is the final word.

| Mark | Meaning |
| --- | --- |
| **HW** | tested on hardware |
| SW | tested, reported `NotHardware` (software as far as the OS says) |
| emu | tested on an emulator or simulator only, not hardware |
| no | unsupported by the chip, OS or browser |
| NI | not implemented in hwmedia |
| ? | implemented, not verified |

Test machines:

| Column | Machine and backend |
| --- | --- |
| NVIDIA | Linux, RTX PRO 6000, NVDEC and NVENC |
| VA-API | Linux, Intel UHD 770 |
| Vulkan | Linux, RTX PRO 6000, Vulkan video into wgpu |
| Win | Windows, RTX 2060, Media Foundation and WIC |
| Mac | macOS 26, M1 Pro |
| iOS | iOS simulator (no iPhone tested) |
| Pi 4 | Raspberry Pi 4, V4L2 (HEVC decode also run on a Pi 5) |
| LG | LG C4 TV, webOS 11.2 (V4L2; the Starfish route is not verified) |
| Web | headless Chrome and Firefox without a GPU |
| Android | x86_64 API 34 emulator |

### Video decode

| Codec | NVIDIA | VA-API | Vulkan | Win | Mac | iOS | Pi 4 | LG | Web | Android |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| H.264 | **HW** | **HW** | **HW** | **HW** | **HW** | ? | **HW** | **HW** | SW | emu |
| HEVC 8 bit | **HW** | **HW** | **HW** | **HW** | **HW** | ? | **HW** | ? | ? | emu |
| HEVC 10 bit | **HW** | **HW** | NI | **HW** | **HW** | ? | **HW** | ? | ? | ? |
| VP8 | **HW** | no | NI | NI | no | no | no | no | SW | emu |
| VP9 | **HW** | **HW** | NI | **HW** | **HW** | ? | no | ? | SW | emu |
| AV1 | **HW** | **HW** | **HW** | no | no | ? | no | ? | SW | emu |
| ProRes | no | no | NI | NI | **HW** | ? | no | NI | NI | NI |

### Video encode

| Codec | NVIDIA | VA-API | Vulkan | Win | Mac | iOS | Pi 4 | LG | Web | Android |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| H.264 | **HW** | **HW** | NI | **HW** | **HW** | ? | **HW** | NI | SW | emu |
| HEVC 8 bit | **HW** | **HW** | NI | **HW** | **HW** | ? | no | NI | ? | emu |
| HEVC 10 bit | **HW** | **HW** | NI | NI | **HW** | ? | no | NI | ? | ? |
| VP8 | no | no | NI | NI | no | no | NI | NI | SW | emu |
| VP9 | no | **HW** | NI | no | no | no | no | NI | SW | emu |
| AV1 | **HW** | no | NI | no | no | ? | no | NI | SW | emu |
| ProRes | no | no | NI | NI | NI | NI | no | NI | NI | NI |

### Audio and images

Linux (NVIDIA, VA-API, Vulkan, Pi 4) has no audio backend (NI). Images on Linux are VA-API JPEG only.

On a Mac the JPEG engine takes baseline images above a small size. It decodes 4:2:2 and 4:4:4 to NV12 only. Anything it cannot take fails with `NoHardware` unless the config sets `allow_not_hardware`, and then ImageIO does it.

| Codec | Direction | VA-API | Win | Mac | iOS | LG | Web | Android |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| AAC | decode | NI | SW | SW | emu | ? | SW | emu |
| AAC | encode | NI | SW | SW | emu | NI | ? | emu |
| Opus | decode | NI | NI | SW | emu | ? | SW | emu |
| Opus | encode | NI | NI | NI | NI | NI | SW | emu |
| MP3 | decode | NI | NI | NI | NI | NI | SW | emu |
| MP3 | encode | NI | NI | NI | NI | NI | no | NI |
| FLAC | decode | NI | NI | NI | NI | NI | SW | emu |
| FLAC | encode | NI | NI | NI | NI | NI | no | NI |
| ALAC | decode | NI | NI | SW | emu | NI | no | NI |
| ALAC | encode | NI | NI | SW | emu | NI | no | NI |
| JPEG | decode | **HW** | SW | **HW** | emu | NI | SW | emu |
| JPEG | encode | **HW** | SW | **HW** | emu | NI | NI | emu |
| PNG | decode | no | SW | SW | emu | NI | SW | emu |
| PNG | encode | no | SW | SW | emu | NI | NI | emu |
| WebP | decode | no | SW | NI | NI | NI | SW | emu |
| WebP | encode | no | NI | NI | NI | NI | NI | NI |
| HEIC | decode | NI | SW | **HW** | emu | NI | no | NI |
| HEIC | encode | NI | NI | **HW** | emu | NI | NI | NI |
| AVIF | decode | NI | SW | SW | emu | NI | SW | NI |
| AVIF | encode | NI | NI | SW | emu | NI | NI | NI |

Audio output readers are separate, see `cargo run --example sink`. LG also takes AC3 and EAC3 audio through Starfish (?).

## Features

| Feature | Default | Effect |
| --- | --- | --- |
| `nvidia` | on | NVDEC and NVENC on 64 bit Linux |
| `vaapi` | on | VA-API on Linux |
| `v4l2` | on | V4L2 stateful decoders and H.264 encoders on Linux |
| `webos` | on | LG webOS on Linux |
| `pipewire` | on | PipeWire and bluez profiles in the audio output reader on Linux |
| `wgpu` | off | Import decoded frames into wgpu, and Vulkan video decode on Linux |
| `conformance` | off | The shared conformance suite used by the tests |

A build with a feature off compiles and its capabilities are not listed. Platform dependencies only build on their platform.

## Tests

```sh
cargo test --workspace --all-features
```

Most tests live in the repository, not in the published crate, and the large fixtures stay out of it too. Hardware tests need the hardware and a switch: `HWMEDIA_GPU_TESTS=1` for NVIDIA, `HWMEDIA_VAAPI_TESTS=1` for VA-API, `HWMEDIA_V4L2_DEVICE=/dev/videoN` for a V4L2 decoder and `HWMEDIA_V4L2_ENCODER=/dev/videoN` for a V4L2 encoder. On Debian, AV1 decode on an Intel GPU needs `intel-media-va-driver-non-free`.

## Release

A release is `cargo publish` from a clean checkout of the tagged commit plus the tag push; the tag run checks the version, the CHANGELOG section and a publish dry run, reports whether crates.io has the version, and creates the GitHub release from the CHANGELOG notes.

## Help

Open an issue at https://github.com/v0l/hwmedia/issues.

## Licence

MIT OR Apache-2.0, at your option.
