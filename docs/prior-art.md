# Prior art

Read in December before designing. Licences come from the crates.io metadata of the latest version. We copy no code. We borrow ideas only from MIT, Apache-2.0 or BSD sources, and we depend on a crate only after reading it in the slice that needs it.

| Project | Licence | What it does | Decision |
| --- | --- | --- | --- |
| wcodecs 0.1.1 | MIT OR Apache-2.0 | WebCodecs shaped decoders for VideoToolbox, Media Foundation, MediaCodec, VA-API and browser WebCodecs. Native decode is AV1 only, audio is software Opus, no encoder, output is copied into CPU memory. Control model: configure, decode, poll events, flush returns a barrier id, reset keeps ids unique. Software fallback (rav1d) is on by default. | Best API reference. We take the poll event model, flush ids, signed microsecond timestamps and open codec strings. We do not take the software fallback, the unbounded input queue or the copy only output. Not a dependency: it bundles software codecs. |
| waterkit-codec 0.3.0 | MIT OR Apache-2.0 | Hardware aware video and audio codec on VideoToolbox, MediaCodec, Media Foundation and VA-API, with wgpu texture output. Lives inside the waterkit framework of camera, sensor and UI crates. | Idea reference for wgpu import. Not a dependency: it pulls in the framework. |
| kessel-video 0.1.9 | MIT OR Apache-2.0 | H.264 through OS codecs, capability query that lists only what the OS has, answer `unsupported` otherwise, a File mode that outputs in presentation order, a scripted fake backend. Also bundles cameras and capture and a pure Rust VP8. | Best reference for the capability query and the fake backend. We take the idea of listing nothing the OS lacks and of a scripted fake. Not a dependency: capture and software VP8 are non goals. |
| alhazen-core 0.7.3 | Apache-2.0 | A whole media engine: HTTP, HLS, demux, pure Rust and OS decoders, audio output. | Out of scope by the non goals. Useful only to see which OS APIs it loads (VA-API and NVDEC through libloading). Not a dependency. |
| moq-video 0.1.25 | MIT OR Apache-2.0 | Capture, encode and decode for Media over QUIC. | Not a dependency: capture and transport. |
| moq-vaapi 0.2.2 | BSD-3-Clause | VA-API H.264 and HEVC encoder and decoder, marked AI generated, development moved to kodecs. | Candidate for the Linux slice after reading. Check the generated code quality first. |
| kodecs-nvenc 0.3.0 | MIT | NVENC and NVDEC bindings that dlopen the driver at run time, so no link time CUDA. | Strong candidate for the NVIDIA part of the Linux slice. dlopen matches the rule that a machine without the driver reports NoHardware instead of failing to start. |
| shiguredo_video_toolbox 2026.2.0 | Apache-2.0 | Bindings for VideoToolbox hardware encoders and decoders. | Candidate for the Apple video slice. Compare with objc2-video-toolbox. |
| video-toolbox 0.3.1 | MIT OR Apache-2.0 | Safe VideoToolbox bindings from apple-media-rs. | Candidate for the Apple video slice. |
| objc2-video-toolbox 0.3.2 | Zlib OR Apache-2.0 OR MIT | Raw generated bindings, part of the objc2 family. | Most likely base for Apple code: permissive, maintained, same family as the AudioToolbox and CoreMedia bindings. |
| mediacodec 0.1.2 | MIT | Small binding to MediaCodec. | Probably too thin. The Android slice should compare it with the `ndk` crate AMediaCodec bindings. |
| cros-codecs 0.0.6 | BSD-3-Clause | Hardware codecs for Linux: V4L2 stateless and VA-API, from ChromeOS. | Candidate for V4L2 stateless and VA-API. Check how much of the decode path is usable without its software fallbacks. |
| W3C WebCodecs and the codec registry | W3C document licence | The model we are shaped after. | The source of the type names, the codec strings and the key or delta chunk model. |

## What the prior art taught

1. Polling with flush barrier ids works on every backend, including the browser, where callbacks queue into the same poll model.
2. Unbounded queues are a recurring weakness. Our queues are bounded and submit reports back pressure.
3. A capability query that probes real hardware is rare. wcodecs says its native queries do not probe hardware. We make the query the first class feature.
4. Nobody hands out native frames behind one type. Copy only output is the common limit, so our frame type carries native handles from the start.
5. Out of band codec setup (av1C, avcC, hvcC) differs per OS. The chunk and config types carry description bytes and let backends normalise them.
6. Nobody models a decoder that presents the picture itself. Players built on the OS media stack hide it behind a whole player object. The TV platforms (LG webOS, Samsung Tizen) only offer that shape, so D21 adds a presented output kind to the same submit and poll API instead of a player.
