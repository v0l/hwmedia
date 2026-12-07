# Platforms

Which operating systems hwmedia reaches, and through which backend.

| Platform | Devices | Backend | API |
| --- | --- | --- | --- |
| iOS, macOS, tvOS | Apple devices | `hwmedia-apple` | VideoToolbox, AudioToolbox, ImageIO |
| Android phones and tablets | | `hwmedia-android` | MediaCodec |
| Google TV and Android TV | Sony Bravia, most TCL, Philips, Hisense and others | `hwmedia-android` | MediaCodec |
| Fire TV (Fire OS) | Amazon sticks and boxes, TVs from other makers | `hwmedia-android` | MediaCodec |
| Roku OS | Roku players, TCL and other Roku TVs | none | out of scope |
| Windows | | `hwmedia-windows` | Media Foundation |
| Linux | | `hwmedia-linux` | VA-API, NVDEC, NVENC |
| Web | | `hwmedia-web` | WebCodecs |

## Google TV and Android TV

Sony Bravia and most TCL televisions run Google TV or Android TV. Both are Android, so they use the Android backend and need no new crate. A TV differs from a phone only in what its codec list holds. The capability probe reads these from `MediaCodecInfo` and, on the host, from a `dumpsys media.codec` text:

| Field in `CodecCaps` | Source | Meaning |
| --- | --- | --- |
| `tunneled` | `FEATURE_TunneledPlayback` | The decoder can present picture itself, synchronised to an audio session. |
| `secure` | `FEATURE_SecurePlayback`, `.secure` decoder name | A decoder for protected content exists. |
| `hdr` | profile names | `Hdr10`, `Hdr10Plus`, `DolbyVision` decode profiles. |
| `bit_depths` | profile names | 10 bit shows when a Main10 style profile exists. |
| `max_width`, `max_height`, `max_frame_rate` | `size-range`, `frame-rate-range` | Largest size and rate over the decoders of the entry, for example 7680x4320 at 60 on an 8K SoC. |

Dolby Vision decoders appear as the codec `Other("dolby-vision")`. A secure decoder is merged into the entry of its codec, so `secure` says one exists, not that every decoder is secure. Entries stay split by hardware and not hardware, and a software decoder is never reported as hardware.

The parser lives in `crates/hwmedia-android/src/probe.rs` and is tested on two recorded style fixtures in `crates/hwmedia-android/tests/fixtures`: a TV with tunneled, secure, HDR10, HDR10 plus, Dolby Vision and AV1 decoders, and a phone without them.

### Tunneled playback

A tunneled decoder is fed an audio session id and the platform shows frames in step with audio, so the application never receives the pictures. That is a presented output, not a frame the caller polls. The option is not added to the open config here: the common API has no presented output kind on this branch, so only the capability flag is reported. When the presented kind lands in the core, a `tunneled` option on the Android video config opens a presented instance and is refused unless `CodecCaps::tunneled` is true.

### HDR output

Decoded 10 bit frames carry HDR10 static metadata (SMPTE 2086 and content light level) and HDR10 plus dynamic metadata in the `MediaFormat` of the output. The wgpu import step needs the transfer function and primaries from that format. The probe reports which HDR formats a decoder accepts. Reading the per frame metadata is part of the video decode slice.

## Fire TV

Fire OS is built on Android, so the Android backend applies. Fire TV codec lists, tunneled behaviour and AV1 or Dolby Vision support differ per model and Fire OS version. The probe reports what the device says, and quirks found on hardware go into the backend with a test.

## Roku

Roku OS has no native decode API for third parties. Applications are written in BrightScript or SceneGraph and hand streams to the platform player. Roku is out of scope. A TCL television running Roku OS is therefore unsupported, while a TCL television running Google TV is covered above.

## What was tested

The parser is tested on the host against fixtures that follow the `dumpsys media.codec` layout. No Sony, TCL or Fire TV hardware was used, and no Android TV emulator was run: this machine has no Android SDK, `adb`, `emulator` or `sdkmanager`, and the Android backend still has no device code to run the conformance script against.

## Only real devices can confirm

1. The real `dumpsys media.codec` layout on Bravia and TCL firmware matches the parser, including vendor profile names.
2. Tunneled playback needs an audio session and a working audio path, and behaves differently per vendor.
3. Secure decoders need a DRM session, so only a licensed player run proves them.
4. Size and frame rate limits are per profile and level on TV SoCs. The probe takes the largest, so a combination such as 8K at 60 in AV1 is unconfirmed.
5. HDR10 plus and Dolby Vision metadata reaching the output format.
6. Fire OS codec quirks.
