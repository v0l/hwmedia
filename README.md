# hwmedia

Hardware media encode and decode for Rust: video, audio and images behind one small API on Windows, Linux, macOS, iOS, Android and the web.

The API has one shape for every codec and every platform. You configure an instance, submit chunks, poll for events, flush and reset. Nothing blocks, queues are bounded, and output is owned by the caller. A capability query tells you what the machine really does in hardware. If there is no hardware path the answer is an error that names the layer that refused. There is no software codec and no silent fallback.

Not in scope: demuxing, containers, network transport, playback clocks, audio output, rendering, cameras and screen capture. The application owns those. [lumina-video](https://github.com/v0l/lumina-video) is the first consumer.

## Status

The API, the types, the capability query, a scripted fake backend and a conformance suite exist. Every OS backend is an empty backend that reports every capability as unsupported until its slice lands. See `docs/design.md` for the decisions and `docs/prior-art.md` for what we read.

## Crates

| Crate | Role |
| --- | --- |
| `hwmedia` | The public crate: re-exports the types, picks the backend for the target, holds the fake backend and the conformance suite (feature `conformance`) |
| `hwmedia-core` | Types, errors, capability query, the traits a backend implements |
| `hwmedia-apple` | VideoToolbox, AudioToolbox, ImageIO |
| `hwmedia-android` | MediaCodec and the NDK image decoder |
| `hwmedia-windows` | Media Foundation and WIC |
| `hwmedia-linux` | VA-API, NVDEC, NVENC, V4L2 stateless |
| `hwmedia-web` | Browser WebCodecs |
| `hwmedia-webos` | LG webOS NDL DirectMedia through dlopen, present only (see `docs/design.md` D22, `docs/webos.md`) |

## Try it

```sh
cargo run -p hwmedia --example caps
```

## Licence

MIT OR Apache-2.0, at your option.
