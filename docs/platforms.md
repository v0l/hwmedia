# Platforms

Which operating systems hwmedia reaches, and through which backend.

| Platform | Devices | Backend | API |
| --- | --- | --- | --- |
| iOS, macOS, tvOS | Apple devices | `hwmedia::apple` | VideoToolbox, AudioToolbox, ImageIO |
| Android phones and tablets | | `hwmedia::android` | MediaCodec |
| Google TV and Android TV | Sony Bravia, most TCL, Philips, Hisense and others | `hwmedia::android` | MediaCodec |
| Fire TV (Fire OS) | Amazon sticks and boxes, TVs from other makers | `hwmedia::android` | MediaCodec |
| Roku OS | Roku players, TCL and other Roku TVs | none | out of scope |
| Windows | | `hwmedia::windows` | Media Foundation |
| Linux | | `hwmedia::nvidia`, `hwmedia::vaapi` | VA-API, NVDEC, NVENC |
| Web | | `hwmedia::web` | WebCodecs |

## NVIDIA VA-API on Linux

The NVIDIA VA-API driver (nvidia-vaapi-driver, direct backend) never finishes a decode in two situations, measured on 595.112.07 with two RTX PRO 6000 cards:

- another GPU context of the same process is alive: an NVENC session or a Vulkan device created through `hwmedia::vkvideo::request_device`. hwmedia refuses the second open with `Unsupported` naming the first, so close the NVIDIA VA-API decoder before opening NVENC or the Vulkan video device on that GPU, or run them in separate processes.
- the CUDA device list is narrower than the installed GPUs (`CUDA_VISIBLE_DEVICES`, which `gpu-run` sets). The decode wedges even with the right `NVD_GPU`, so hwmedia refuses it with `Unsupported`. Unset `CUDA_VISIBLE_DEVICES` for the VA-API process. `NVD_GPU` is a CUDA ordinal, and hwmedia refuses a value that is not the ordinal of the chosen render node's PCI bus id. The driver has no other mapping, so leave `NVD_GPU` unset and it matches the DRM fd to CUDA by UUID.

NVIDIA VA-API work in one process is also serialised behind one lock, and every `vaSyncSurface` is bounded by `VideoDecoderConfig::sync_timeout`. The default is 8.2 s: the slowest healthy sync measured over 50 frames of 1080p H.264 in six runs was 82 ms (p50 1.2 ms, p99 2.5 to 5 ms), times a factor of 100. A sync that passes the bound returns `Platform(-1)` saying the driver is wedged.

## Google TV and Android TV

Sony Bravia and most TCL televisions run Google TV or Android TV. Both are Android, so they use the Android backend and need no new crate. A TV differs from a phone in what its codec list holds and in one playback mode. The capability table shows these columns for every entry:

| Column or field in `CodecCaps` | Source on a device | Meaning |
| --- | --- | --- |
| `output` | derived from `tunneled` | `both` when a decoder tunnels (frames and a tunnel), `frames` otherwise |
| `tunneled` | `AMediaCodecInfo_isFeatureSupported("tunneled-playback")` | A decoder can present the picture itself, in step with an audio session. |
| `secure` | `"secure-playback"` feature or a `.secure` decoder name | A decoder for protected content exists. |
| `hdr` | `AMediaCodecInfo_isFormatSupported` with the HDR profile ids | `Hdr10`, `Hdr10Plus` (and `DolbyVision` from the `video/dolby-vision` decoder). |
| `bit_depths` | the same profile probe | 10 shows when a 10 bit profile is accepted. |
| `max_width`, `max_height`, `max_frame_rate` | `ACodecVideoCapabilities` ranges and trial configures | Largest size and rate over the decoders of the entry, for example 7680x4320 at 60 on an 8K SoC. |

Feature and profile queries are API 36 calls, resolved at run time, so on an older device the flags stay false and the table never claims more than the device said. Dolby Vision decoders appear as the codec `Other("dolby-vision")`. A secure decoder is merged into the entry of its codec, so `secure` says one exists, not that every decoder is secure. Entries stay split by hardware and not hardware, and a software decoder is never reported as hardware, including the emulator's goldfish codecs that the OS itself labels hardware accelerated.

The same flags can be read on a host from a `dumpsys media.player` text (`dumpsys media.codec` on some builds) with `hwmedia::android::dump::capabilities_from_dump`. The parser reads both the one line layout of older builds and the multi line layout of Android 16. It is tested on three fixtures in `crates/hwmedia/tests/fixtures`: a hand written TV with tunneled, secure, HDR10, HDR10 plus, Dolby Vision and AV1 decoders, a hand written phone without them, and a dump recorded from the Google TV emulator image.

### Tunneled playback

A tunneled decoder is fed an audio session id and a surface, and the platform shows frames in step with audio, so the application never receives the pictures. In the common API that is a presented instance (design D21): `Backend::open_presented_video_decoder` with `PresentTarget::Tunnel { audio_session_id, window }`, where `window` is an `ANativeWindow` pointer as a number. The clock is `ClockOwner::Platform`. The open is refused with `Unsupported` from the capability layer when no decoder of the codec offers tunneled playback, when the target is not a tunnel, or when a frame request is made on a codec that has no frames. The Android instance sets `feature-tunneled-playback` and `audio-session-id` on the `MediaFormat`, opens only a decoder that supports the feature, and reports `Started` and `FirstFramePresented` when the first chunk is accepted and `Ended` before `Flushed`. A tunnel is bound to its session and surface at open, so `set_target` accepts only the same target.

### HDR output

Decoded 10 bit frames carry HDR10 static metadata (SMPTE 2086 and content light level) and HDR10 plus dynamic metadata in the `MediaFormat` of the output. The wgpu import step needs the transfer function and primaries from that format. The probe reports which HDR formats a decoder accepts. Reading the per frame metadata is part of the video decode slice.

## Fire TV

Fire OS is built on Android, so the Android backend applies. Fire TV codec lists, tunneled behaviour and AV1 or Dolby Vision support differ per model and Fire OS version. The probe reports what the device says, and quirks found on hardware go into the backend with a test.

## Roku

Roku OS has no native decode API for third parties. Applications are written in BrightScript or SceneGraph and hand streams to the platform player. Roku is out of scope. A TCL television running Roku OS is therefore unsupported, while a TCL television running Google TV is covered above.

## What was tested

No Sony, TCL or Fire TV hardware was used.

Host tests (`cargo test --workspace --all-features`): the dump parser on the three fixtures, the profile id classification, the presented tunnel logic, and the tunneled path of `conformance::run_presented` against the fake backend (`crates/hwmedia/tests/tunneled.rs`), which covers events, back pressure, reset, close, target validation and the refusal of a tunnel open on an entry that does not tunnel.

Emulator: the Google TV image `system-images;android-36;google-tv;x86_64` (8.2 GB) was booted headless (`-no-window -no-audio -gpu swiftshader_indirect`), reporting `google/sdk_google_atv64_amati_x86_64`, API 36, with the `android.hardware.type.television` and `android.software.leanback` features. `scripts/android-test.sh` ran on it. The device probe lists no tunneled, secure or HDR decoder on this image, and `android_probe_agrees_with_dumpsys` checks that the on device flags equal the ones the host parser reads from `dumpsys media.player` on the same device (both false for every codec). The image's hardware labelled goldfish codecs are classified `NotHardware`, which fixed the existing `android_refuses_not_hardware_without_the_flag` test on this image. The shared video suite still fails on the goldfish decoders of this image (`android_h264_conformance`, `android_hevc_conformance`, `android_vp9_conformance`), exactly as on the unchanged main branch on the same image, so that is not caused by this slice. The presented tunnel path itself was not exercised on a device: the emulator has no tunneling decoder.

## Only real devices can confirm

1. The real `dumpsys` layout on Bravia and TCL firmware matches the parser, including vendor profile names, and that the API 36 feature calls agree with it.
2. Tunneled playback needs an audio session, an `AudioTrack` with a hardware sync id, a surface and a working audio path, and behaves differently per vendor. `FirstFramePresented` here means the platform accepted the first chunk, not that a picture is on screen.
3. Secure decoders need a DRM session, so only a licensed player run proves them.
4. Size and frame rate limits are per profile and level on TV SoCs. The probe takes the largest, so a combination such as 8K at 60 in AV1 is unconfirmed.
5. HDR10 plus and Dolby Vision metadata reaching the output format, and which profile ids a vendor decoder accepts.
6. Fire OS codec quirks.
