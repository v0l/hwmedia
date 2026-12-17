# Design

This file records every design decision. Each one has the reasons next to it. The WebCodecs model and the crates in `prior-art.md` are references, not a spec. Where a plainer Rust shape is easier for the OS backends, we use the plainer shape.

## D1. One small shape, not WebCodecs

Decision: every codec instance has the same five calls: `submit`, `poll`, `flush`, `reset`, `close`. It is created already configured. There is no configure call, no unconfigured state, no `dequeue` event, no promises and no WebCodecs names.

Reasons:

1. It is the common ground of what the platforms really offer. VideoToolbox and Media Foundation deliver output on their own threads. MediaCodec offers a synchronous buffer mode and an asynchronous callback mode. VA-API and NVDEC or NVENC give explicit surfaces and bitstream buffers that the caller drains. The browser is callback based. Submit plus poll maps onto all of them without a blocking call and without an async runtime.
2. A configure call that can fail later and leave an object half alive is a state the callers must track. Opening with a config makes an instance that is either valid or an error.
3. The web backend adapts to us: its callbacks push into a queue that `poll` drains. We do not bend the native backends to a callback model.

Unusual points against WebCodecs:

| WebCodecs | hwmedia | Why |
| --- | --- | --- |
| `configure` then `decode` | `open_*(config)` then `submit` | One valid state. |
| codec registry string is the identifier | `Codec` enum with `Other(String)` | Typed matching, compile time coverage, strings only for the unknown. |
| `decode` always accepts | `submit` returns the input back when the queue is full | Bounded memory and no hidden blocking. |
| `flush()` promise | `flush()` returns a `FlushId`, `poll` yields `Flushed(id)` | No runtime needed, works for polling loops. |
| `decodeQueueSize` and `dequeue` event | `NeedMoreInput` event and the `Full` result | One mechanism each. |
| `isConfigSupported` result is advisory | `Capabilities::check` is the single source of truth | `open_*` runs the same check, so a config that passes the query opens and a config that fails never does. |

## D2. The instance contract

```rust
pub trait Instance: Send {
    type Input;
    type Output;
    fn submit(&mut self, input: Self::Input) -> Result<(), SubmitError<Self::Input>>;
    fn poll(&mut self) -> Option<Event<Self::Output>>;
    fn flush(&mut self) -> Result<FlushId>;
    fn reset(&mut self) -> Result<()>;
    fn close(&mut self);
}
```

The six public kinds are aliases of this trait: `VideoDecoder` (chunk in, frame out), `VideoEncoder` (frame in, chunk out), `AudioDecoder`, `AudioEncoder`, `ImageDecoder` (chunk in, image out), `ImageEncoder` (image in, chunk out). One trait means one conformance suite and one set of rules.

Rules:

1. `submit` never blocks. When the bounded input queue is full it returns `SubmitError::Full(input)` and the caller keeps the input. Any other refusal is `SubmitError::Failed(error, input)`. The input is always handed back.
2. `poll` never blocks and returns `None` when nothing is ready. `None` does not mean finished.
3. Events are `Output(o)`, `Flushed(id)`, `FormatChanged(format)`, `NeedMoreInput` and `Error(e)`.
4. `NeedMoreInput` is sent once each time the backend has consumed everything submitted and drained every output it can produce without more input. A backend that still holds frames for reordering does not send it: the caller must flush.
5. `flush` returns an id at once. `Flushed(id)` comes after every output of everything submitted before the flush, and before any output of later submits. Ids grow with each flush and are not reused after reset.
6. `reset` drops queued input, undelivered output and pending flush ids, and clears a failed state. A decoder then needs a key chunk first. Chunks of work already inside the OS are discarded when they come back.
7. `close` is idempotent and releases the OS resources and the instance slot. Drop calls it. After close `submit` fails with `InvalidState`, `flush` and `reset` fail with `InvalidState`, and `poll` returns `None`.
8. Output is bounded too. When the caller does not poll, the backend stops consuming input and `submit` reports `Full`.
9. A decoder needs a key chunk as its first input after open or reset. A delta chunk then fails with `InvalidState`.
10. An `Error` event leaves the instance failed: later submits fail with the same error until `reset` or `close`.
11. Dropping an instance never leaves a thread behind. A backend that owns a worker joins it in `close`, with a documented bound in its slice.

## D3. Ordering

Decoders accept chunks in decode order and emit frames in presentation order with their timestamps. Reordering of B frames is the backend's job. Encoders emit chunks in decode order with the pts of the frame they carry. Timestamps are signed microseconds (`i64`), and negative values are legal.

Reason: callers should not need a codec specific reorder buffer, and every backend either already reorders (VideoToolbox, Media Foundation, MediaCodec) or has the DPB logic in its own slice (VA-API, NVDEC).

## D4. Codecs

```rust
pub enum Codec { H264, Hevc, Av1, Vp8, Vp9, ProRes, Aac, Opus, Alac, Flac, Mp3, Jpeg, Png, Heic, Avif, Webp, Other(String) }
```

A closed enum with an `Other(String)` escape. Codec level details (profile, level, bit depth, chroma format) are typed fields in the config, not packed in a string. Backends map to their own names (fourcc, MIME type, `avc1.64001f` for the browser). Parsing a registry string into a config is a helper for applications, not part of the contract.

Parameter sets are side data: H.264 and HEVC parameter sets, AV1 sequence header, AAC AudioSpecificConfig. Chunks carry `side_data` and so do decoder configs. A config with parameter sets in `side_data` and a stream with in band sets both work: the backend normalises (avcC, hvcC, av1C, Annex B) and the config declares the packaging (`AnnexB` or `LengthPrefixed`).

## D5. Frames and buffers

`VideoFrame` has a size, a pts, a duration, a `ColorSpace`, optional `HdrMetadata` and a `FrameData`: either `Cpu { format, planes }` (RGBA8, NV12, I420, P010) or `Native(NativeFrame)`. A `NativeFrame` names its kind: IOSurface, CVPixelBuffer, AHardwareBuffer, D3D11 shared handle, DMABuf (planes with fd, offset, stride, plus DRM fourcc and format modifier) or a browser `VideoFrame`. It also holds an optional owner that releases the OS object on drop.

Returned frames and buffers are owned by the caller. Native frames hold a reference to the OS object until dropped, so the caller can keep one past the next poll. A config asks for `Any`, `Cpu(format)` or `Native` output. A backend that cannot give the request answers `Unsupported` at open, never a silent copy.

`AudioData` is interleaved or planar f32 or i16 PCM with a sample rate, channel count and pts. `ImageData` is a `FrameData` with a size and a colour space. Colour space is primaries, transfer, matrix and range. HDR metadata is mastering display plus content light levels.

## D6. Errors

Every error names the layer that refused and the kind.

| Layer | Meaning |
| --- | --- |
| `Api` | The call was wrong: bad config values, wrong state. |
| `Capability` | The capability query says no. |
| `Backend` | The backend crate has not got the feature (the empty backends say this). |
| `Os` | The platform returned a code. |

| Kind | Meaning |
| --- | --- |
| `Unsupported` | Not offered by this backend or machine. |
| `NoHardware` | Only a path that is not hardware exists and the config did not allow it. |
| `ResourceLimit` | Instance limit or memory. |
| `InvalidConfig` | The values are wrong, for example zero width. |
| `InvalidState` | Closed instance, delta chunk before a key chunk. |
| `Platform(code)` | OS error code, with its message. |

There is never a software fallback. The config flag `allow_not_hardware` lets a caller accept an implementation that the OS reports as not hardware (for example a system codec). Without it that path answers `NoHardware`. We never open our own software path.

## D7. Capability query

`Backend::capabilities()` returns a `Capabilities` value with one `CodecCaps` per media kind, direction, codec and implementation kind. Each entry has the largest size and frame rate, profiles with their highest level, bit depths, chroma formats, maximum concurrent instances, low latency support, and for encoders the rate control modes and temporal layers. Audio entries have sample rates and the channel limit.

`Capabilities::check(media, direction, config)` is the one function that decides whether a config may be opened. `open_*` calls it first. It returns the refusal of the closest entry, so the message says what failed. A zero in a limit means the backend does not report one, and the check then leaves that limit open. A backend must fill in what it knows from a real probe of the machine (VA-API profile queries, NVDEC capability queries, MediaCodec capability info, VideoToolbox hardware support calls), and must leave a codec out when the probe says no.

The numbers in a `CodecCaps` come from the probe at run time. The core carries no default limit.

## D8. Backends

```rust
pub trait Backend: Send + Sync {
    fn name(&self) -> &str;
    fn capabilities(&self) -> Capabilities;
    fn open_video_decoder(&self, config: VideoDecoderConfig) -> Result<Box<VideoDecoder>>;
}
```

One trait covers the six kinds, with one `open_*` method each. The default methods run the capability check and then answer `Unsupported` from the `Backend` layer. A backend implements `capabilities` and the `open_*` methods it has. Each platform module exposes `backend()` (`hwmedia::apple::backend()` and so on), and off its platform it is the empty backend: no capability, every open an `Unsupported` error. `hwmedia::backend()` picks one by `cfg(target_os)` and `cfg(target_arch = "wasm32")`, see D11.

Reason for one trait with defaults: a backend crate can fill in one kind per slice without touching the others, and the object safe signature lets `hwmedia` hold it as `Arc<dyn Backend>`.

## D9. Web

Browser WebCodecs is callback based and its promises are async. The web backend owns a queue that its callbacks push into. `poll` drains that queue and never awaits. `flush` calls the browser `flush()` and pushes `Flushed(id)` into the queue when the promise resolves. The capability query on the web cannot be synchronous because `isConfigSupported` is a promise, so `hwmedia::web` offers an async `probe()` that fills a cached `Capabilities` which `capabilities()` returns. Until the probe has run, `capabilities()` is empty and says so. This is the only async function in the crate, and it is only in the web crate.

Implementation notes from the web slice (`crates/hwmedia/src/web`):

1. Instances hold the browser codec and closures on the main thread. They are not `Send` in practice, so the crate wraps them in an unsafe `Local` marker: use a backend instance on the thread that created it.
2. Browser queue sizes bound input: `submit` returns `Full` once the browser `decodeQueueSize` or `encodeQueueSize` reaches 8, or 16 events wait in the output queue.
3. `flush` resolves into `Flushed(id)` then `NeedMoreInput`. WebCodecs wants a key chunk after `flush` and `reset`, so decoders refuse a delta chunk there with `InvalidState`.
4. `reset` closes and rebuilds the browser codec and bumps an epoch, so late callbacks from the old codec are dropped.
5. Hardware is asked with `hardwareAcceleration: prefer-hardware`. A codec that only passes with `no-preference` is listed as `NotHardware`, and `open_*` answers `NoHardware` unless `allow_not_hardware` is set. Audio has no hardware flag in WebCodecs, so every audio and image entry is `NotHardware`.
6. Decoded video is a `Native` frame of kind `BrowserVideoFrame` that owns the browser `VideoFrame` and closes it on drop. `OutputPreference::Cpu` copies through `copyTo`. The browser only converts to RGBA, so a CPU request for another format must match the frame format or it answers `Unsupported`.
7. Tests run in headless Chrome with `scripts/web-test.sh` (wasm-bindgen-test, chromedriver, a named systemd unit). The script builds its tools under `~/.cache/hwmedia-web` (override with `HWMEDIA_WEB_TOOLS`): a `wasm-bindgen-cli` at the version in `Cargo.lock` and a chromedriver for the installed Chrome major version. The CI `web` job runs the same script. That job is unproven until it has run on GitHub.

The web suite is `crates/hwmedia/tests/web_conformance.rs`. It is separate from the shared suite in `hwmedia::conformance` because that one sleeps and blocks, which a browser main thread cannot do while callbacks wait to fire. The web suite is async and sleeps through a timer. It feeds its decoders real streams made by its own encoder, as the shared suite does in `Subject.real` mode. It runs per codec for VP8 and H.264, with `allow_not_hardware` set because this browser has no hardware path. Mapping to the shared case names, with `<c>` the codec:

| Shared case | Web case |
| --- | --- |
| `unsupported_config_is_refused` | `unsupported_config_is_refused` (decoder only) |
| `invalid_config_is_refused` | `invalid_config_is_refused` (decoder only) |
| `video_{decoder,encoder}_submit_after_close_fails` | `<c>_video_{decoder,encoder}_submit_after_close_fails` |
| `video_{decoder,encoder}_close_is_idempotent` | `<c>_video_{decoder,encoder}_close_is_idempotent` |
| `video_{decoder,encoder}_poll_never_blocks` | `<c>_video_{decoder,encoder}_poll_never_blocks` (1000 idle polls, no second thread) |
| `video_{decoder,encoder}_back_pressure_returns_input` | `<c>_video_{decoder,encoder}_back_pressure_returns_input` |
| `video_{decoder,encoder}_flush_barrier_ordering` and `_timestamps_survive_round_trip` | `<c>_video_{decoder,encoder}_flush_barrier_and_timestamps` (one case) |
| `video_{decoder,encoder}_reset_drops_pending_work` | `<c>_video_{decoder,encoder}_reset_drops_pending_work` |
| `video_{decoder,encoder}_drop_releases_instance_slot` | `<c>_video_{decoder,encoder}_drop_releases_instance_slot` |
| `video_{decoder,encoder}_instance_limit_is_enforced` | `<c>_{Decode,Encode}_instance_limit_is_enforced` |
| `video_decoder_delta_first_is_refused` | `<c>_video_decoder_delta_first_is_refused` |
| `video_encoder_key_frame_request` | `<c>_video_encoder_key_frame_request` |

That is 2 shared cases plus 16 per codec, 34 in all, plus the 4 instance limit cases. The web probe reports no instance limit (`max_instances` is 0, the browser publishes none), so the instance limit cases pass without opening anything. They are present so a limit added later is checked. Not mirrored: the threaded form of `poll_never_blocks`, the unsupported and invalid config checks for the encoder, and the shared suite's `Subject` factory shape. Audio and image cases exist only in `tests/media.rs` (Opus round trip, PNG decode to CPU and native, VP8 decode to native and CPU), not in either conformance suite.

## D10. Zero copy handoff to wgpu

`import_to_wgpu(device, frame)` returns an `ImportedFrame` with one wgpu texture per plane (`ImportedPlane`: texture, view, format, size). It lives behind the `wgpu` feature of `hwmedia` (module `wgpu_import`) and matches wgpu 30, the version lumina-video builds against. A frame the device cannot import answers `Unsupported` from the `Backend` layer with the reason, and nothing is copied through the CPU behind the caller's back, so the caller can pick a CPU upload. `read_frame` (blocking) and `read_frame_async` copy the planes back for tests. The device must be created with the features the route needs (`TEXTURE_FORMAT_NV12`, `VULKAN_EXTERNAL_MEMORY_DMA_BUF` and `VULKAN_EXTERNAL_MEMORY_FD` on Vulkan, `TEXTURE_FORMAT_NV12` or `TEXTURE_FORMAT_P010` on D3D12), otherwise the import is refused.

| Native frame | Route | Proven by readback on |
| --- | --- | --- |
| IOSurface or CVPixelBuffer | Metal: one texture per plane from `newTextureWithDescriptor:iosurface:plane:` on the wgpu Metal device, wrapped with `texture_from_raw`. NV12 and P010. | Apple M1 Pro, exact bytes of a generated NV12 pattern |
| DMABuf | Vulkan: one image per plane with `VK_EXT_image_drm_format_modifier` explicit layout and `VK_EXT_external_memory_dma_buf`, a dedicated allocation from a duplicated fd, then an acquire barrier from the foreign queue. NV12 only. Refused when the device cannot sample the frame's modifier for the plane formats. | RTX PRO 6000 (GPU1), exact bytes of a generated NV12 pattern, 7 modifiers |
| D3D11 shared handle | D3D12: `OpenSharedHandle` on the wgpu device, wrapped with `texture_from_raw`, planes read through plane aspects. NV12 and P010. The Windows decoder now shares with an NT handle that the frame owns and closes. | RTX 2060, exact bytes of a generated pattern and of a Media Foundation decode (worst luma difference 0). The tests pick the D3D12 adapter by query (not software, `TEXTURE_FORMAT_NV12`, and for the decode test the LUID the Media Foundation probe reports) and print `skipped` with every rejected adapter otherwise; the hosted `windows-latest` runner has no such adapter, so there they are skipped, not proven |
| Browser `VideoFrame` | WebGPU: `copyExternalImageToTexture` into an RGBA8 texture, which needs the queue, so `import_to_wgpu_with_queue`. `import_to_wgpu` without a queue is refused. The copy is a GPU to GPU copy inside the browser, not a zero copy alias, because WebGPU gives no way to alias a `VideoFrame`. | Headless Chrome with the SwiftShader WebGPU adapter (software), exact RGBA bytes |
| AHardwareBuffer | Vulkan `VK_ANDROID_external_memory_android_hardware_buffer`. Not written: it compiles to `Unsupported`, and there is no device here to prove it. | none |

The NVIDIA VA-API driver exports NV12 DMABufs in a block linear modifier (`0x300000000201014` on this GPU) that Vulkan on the same GPU does not list for sampling, so those frames are refused by modifier with a clear message instead of being read as zeros. The Linux importer is proven with DMABufs exported from Vulkan itself in every modifier the driver offers for both plane formats. `export_dma` falls back to separate layers because the NVIDIA VA-API driver refuses composed layers. CUDA device frames are produced by the NVIDIA decoder with `OutputPreference::Native` (D14 item 7). `NvidiaBackend::export_dma_buf` exports such a frame as a linear NV12 DMABuf with `cuMemGetHandleForAddressRange` (`CU_MEM_RANGE_HANDLE_TYPE_DMA_BUF_FD`). Measured on GPU1 (driver 595.112.07): the driver reports `CU_DEVICE_ATTRIBUTE_DMA_BUF_SUPPORTED` and POSIX fd handles, and all three CUDA export routes succeed (DMABuf of a `cuMemAlloc` range, DMABuf of a `cuMemCreate` range, `cuMemExportToShareableHandle` as a POSIX fd). Vulkan on the same GPU answers `vkGetMemoryFdPropertiesKHR` with `memoryTypeBits` 0 for both DMABuf fds, so no DMABuf from CUDA can be imported, and the importer answers `Unsupported` naming that query. Only the opaque fd from `cuMemExportToShareableHandle` imports into Vulkan (`OPAQUE_FD`, memory type 0 accepted), which is the CUDA external memory route and not a DMABuf, so it is not offered through `import_to_wgpu`. It is offered as a library path instead, `CudaWgpuBridge` (D14 item 11). Tests: `wgpu_import_cuda` (export succeeds, import refusal names the query) and `cuda_vulkan_routes` (the three measurements).

Device identity. Every `NativeFrame` carries `device: Option<DeviceIdentity>` (Vulkan device UUID and PCI bus id on Linux, LUID on Windows, registry id on Apple) and every `CodecCaps` entry says which device it was probed on. `VideoDecoderConfig::device` takes a `DeviceTarget` that the application fills from its own wgpu adapter info (`DeviceTarget::from_pci_bus_id`, `from_uuid`, or the fields directly). A capability check refuses a target that names another device, `NvidiaBackend::probe_device`, `VaapiBackend::probe_device` and `LinuxBackend::probe_on` open the part on the named device, and the Windows decoder picks the adapter by LUID. `wgpu_import::device_identity(device)` reads the identity of a wgpu device, and `import_to_wgpu` refuses a frame whose identity conflicts with it with an `Unsupported` error that names both devices. Identities compare only on the fields both sides have. The crate never chooses a device: the application does. Measured on GPU1: the wgpu Vulkan device, the CUDA decoder frames and the NVDEC capability entries all report uuid `e8d7b1ee-d837-9288-f3cb-72d43b208876`, pci `0000:21:00.0` (`wgpu_import_cuda`, 10 of 10 green, 1.5 to 1.8 s each).

Apple identity. A VideoToolbox frame is an IOSurface backed CVPixelBuffer. An IOSurface is shared memory that no Metal device owns until a device wraps one of its planes, and the hardware decoder is not a Metal device, so the producing device is not knowable from the frame. `NativeFrame::device` is therefore `None` for Apple frames and Apple capability entries carry `device: None` (identity unknown), rather than a guess such as the default Metal device that would refuse good frames on a machine with more than one GPU. The importer treats `None` as not checked: it refuses only when both sides carry an identity and they conflict. `wgpu_import::device_identity` reads the importing Metal device's `registryID`, and a frame that does carry a registry id of another device is refused with both ids in the message. Proven on the M1 Pro (`wgpu_import_apple`): an unknown frame imports, a frame with the device's own registry id imports, a frame with another registry id is refused, and each readback equals the generated pattern.

NVIDIA no copy routes, measured on GPU1 (RTX PRO 6000, driver 595.112.07, wgpu 30, `vulkan_video_probe` and `nvidia_wgpu_routes`).

Vulkan video decode. The device reports `VK_KHR_video_queue`, `VK_KHR_video_decode_queue`, `VK_KHR_video_decode_h264`, `VK_KHR_video_decode_h265`, `VK_KHR_video_decode_av1`, `VK_KHR_video_decode_vp9` and `VK_KHR_video_maintenance1` (full list printed by the test). Queue family 3 is `VIDEO_DECODE | TRANSFER` with 4 queues. Capability queries for 4:2:0 8 bit: H.264 High 48x16 to 4096x4096, HEVC Main 144x144 to 8192x8192, AV1 Main 128x128 to 8192x8192, all with `DPB_AND_OUTPUT_COINCIDE`, 16 DPB slots, and the decode target format is `G8_B8R8_2PLANE_420_UNORM` in optimal tiling, sampled and transfer source capable. The route into wgpu works with wgpu 30: `wgpu::hal::vulkan::Adapter::open_with_callback` lets the application add the video extensions and a queue create info for the decode family, then `wgpu::Adapter::create_device_from_hal` wraps that device, and the application then owns images created on the same `VkDevice` that wgpu renders with (`texture_from_raw`, as the importer already does). That device opening is proven. The decoder is `hwmedia::vkvideo` (Linux, feature `wgpu`). The application opens its wgpu device with `hwmedia::vkvideo::request_device(&adapter, &descriptor)`, which adds the video queue and decode extensions, a decode queue family and one extra graphics queue, and wraps the result with `create_device_from_hal`; the crate never picks an adapter. `VulkanVideoBackend::new(&device)` then probes that device and lists only codecs that pass the readback proof below. Frames come out as `NativeKind::VulkanVideo`, whose owner is an NV12 image created on the same `VkDevice` as wgpu, and `import_to_wgpu` wraps it with `texture_from_raw` and no host copy and no cross device copy. Decode runs on the decode queue family and the output image changes owner to the graphics family with a queue family ownership transfer (release on the decode queue, acquire on the graphics queue), checked with `VK_LAYER_KHRONOS_validation` including synchronization validation: no validation message in any run of the H.264 and HEVC tests. The layer needs `VK_LAYER_DISABLES=VK_VALIDATION_FEATURE_DISABLE_UNIQUE_HANDLES_EXT` on this driver, because with wrapped handles the first `vkQueueSubmit` of a video decode crashes inside `libnvidia-glcore` (SIGSEGV, 595.112.07), before any validation message is printed. A picture that is kept as a reference is decoded into a DPB slot and then copied to the output image with `vkCmdCopyImage` inside the GPU, because the NVIDIA decoder reports `DPB_AND_OUTPUT_COINCIDE` and one image cannot be both a reference slot and a frame the application keeps; a picture that is not a reference is decoded straight into the output image. So the route is no copy across devices and one on card copy per reference picture. Decoding is synchronous on the calling thread (one fence wait per picture). H.264 (High, 8 bit 4:2:0, progressive) and HEVC (Main) pass the readback proof: all 10 frames of the 320x240 fixtures read back through the wgpu texture equal the ffmpeg software decode frame by frame (`crates/hwmedia/tests/vulkan_video_decode.rs`, GPU1 only). AV1 (Main, 8 bit 4:2:0, no film grain, no superres) passes the same proof on the committed 320x240 fixture and on two libaom streams (loop filter on and off, CDEF off), 5 runs each on GPU1, RTX PRO 6000 Blackwell, driver 595.112.07: every frame read back through the wgpu texture equals the ffmpeg software decode, and its capability table row is listed with provider `vulkan-video`. The chroma mismatch of issue 2125 was the sequence header, colour config and timing Std structures passed to `vkCreateVideoSessionParametersKHR` living on the stack: the driver keeps reading them after the call returns, so the decoder now owns them for its lifetime.

Unsafe in `vkvideo` follows four rules. First, every Vulkan handle (images, views, memory, session, parameters, command pools, fences) is created and destroyed through the `ash::Device` held by an `Arc<Context>`, and every owner of a handle holds that `Arc`: `Engine` and `Pool` hold it directly, a `Pooled` image holds its `Pool`, and a frame holds its `Pooled`, so the device functions of the context outlive every handle and a frame that outlives the decoder and the backend still has a live context (`frames_outlive_the_decoder_and_the_backend` drops both and reads the frames back). The wgpu device itself is kept alive by the application, which owns it. Second, no raw pointer outlives the call that receives it: the `pNext` chains, Std structures, offset arrays and slot lists are locals of the function that issues `vkCmdDecodeVideoKHR`, and the only chain that is stored, the video profile, lives in a `Box` owned by the `Profile` that every session and image holds. Third, Std structures that the driver reads are built with `mem::zeroed` and then filled, never from uninitialised padding, and arrays whose length the driver assumes are padded to the Std maximum. Fourth, `Send` and `Sync` are asserted for `Context` and `Send` for `Engine` only because Vulkan permits use from any thread when access is externally synchronised, and the decode queue, the graphics queue and the command buffers are behind a `Mutex` or reached only through `&mut self`.

Opaque fd route. CUDA memory made with `cuMemCreate` (POSIX fd handle type, granularity aligned, read write access) exports with `cuMemExportToShareableHandle`. Vulkan imports that fd as `OPAQUE_FD` memory (memory type 0 accepted) bound to a linear `R8_UNORM` or `R8G8_UNORM` image created on the wgpu device with `ExternalMemoryImageCreateInfo`, wrapped with `texture_from_raw`. NVDEC cannot decode into that memory: `cuvidMapVideoFrame` returns a surface owned by the decoder. So each frame needs one device to device `cuMemcpy2D` into the imported allocation. This route is therefore not zero copy, it is one copy inside the GPU, and no PCIe transfer. Wgpu readback of 3 frames per size equals the CPU decode of the same stream byte for byte at 1080p, 1632p and 2160p.

Decode to wgpu texture time, per frame, median of 10 repeats of 30 frames each (H.264 from ffmpeg `testsrc2`, libx264 ultrafast, no B frames, generated at test time), one clean process per run, GPU1 only. A1 and A2 are the same decode only measurement run twice, so the A/A spread is the larger of the two min to max ranges and of their medians difference.

| Size | NVDEC decode only A1 / A2 (ms) | A/A spread (ms) | Plus device to device copy into the opaque fd image (ms) | Copy cost over A1 (ms) | Via host: NVDEC to CPU to `write_texture` (ms) |
| --- | --- | --- | --- | --- | --- |
| 1920x1080 | 1.575 / 1.586 | 0.295 | 1.583 | 0.007 | 2.039 |
| 2176x1632 | 1.876 / 1.857 | 0.189 | 1.908 | 0.032 | 2.887 |
| 3840x2160 | 3.174 / 3.105 | 0.602 | 3.166 | minus 0.008 | 5.268 |

The device to device copy costs less than the A/A spread at every size, so it cannot be told apart from the decode alone on this card. The host route is slower than the opaque fd route by 0.46, 0.98 and 2.10 ms per frame, which is above the A/A spread at each size. The whole binary passed 10 of 10 runs from a clean shell (12.6 to 20.9 s each, two runs of 64.6 and 88.8 s that waited on the GPU lock).

Vulkan video route, same streams, same sizes, GPU1 only, release build, 10 runs each in a clean process (`env -i`, one `gpu-run 1` per run, 5.0 to 5.8 s per run for this binary and 12.3 to 13.7 s for the opaque fd binary), values are the median over the 10 runs of the per run median in ms per frame. A/A is the decode only measurement run twice in the same process, the spread is the larger of the two min to max ranges and of their difference, median over the 10 runs. The comparison rows were measured again in the same session, so this table has its own opaque fd and decode only numbers:

| Size | Vulkan video decode only (A1 / A2) | A/A spread | Vulkan video decode plus wgpu texture import | NVDEC decode only (A1 / A2) | A/A spread | NVDEC plus copy into the opaque fd image | NVDEC to host to `write_texture` |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 1920x1080 | 0.694 / 0.683 | 0.134 | 0.698 | 1.773 / 1.762 | 0.532 | 1.757 | 2.438 |
| 2176x1632 | 1.151 / 1.155 | 0.137 | 1.196 | 2.104 / 2.103 | 0.504 | 2.082 | 3.558 |
| 3840x2160 | 2.594 / 2.676 | 0.383 | 3.544 | 3.342 / 3.337 | 0.593 | 3.356 | 6.338 |

The fair comparison is the last route to a wgpu texture on each side: Vulkan video decode plus import against NVDEC plus the copy into the opaque fd image. At 1080p the Vulkan route is 1.06 ms per frame faster and at 1632p 0.89 ms faster, both well above the larger A/A spread (0.53 ms and 0.50 ms), so it beats the opaque fd route there. At 2160p it does not: 3.544 against 3.356 ms, the Vulkan route is 0.19 ms slower, inside the spread, and the decode alone is 0.75 ms faster but the import and the reference copy at that size take it back. Per frame import cost is within the A/A spread at 1080p and 1632p and 0.95 ms at 2160p. The rows above are H.264 from ffmpeg `testsrc2` with no B frames.

HEVC through the Vulkan video route, same method (10 runs, each a clean `env -i` process under `gpu-run 1`, 4.2 to 5.5 s per run, all exit 0, `HWMEDIA_BENCH_CODEC=hevc`, libx265 ultrafast, no B frames, 30 frames, key frame every 15), median over the 10 runs in ms per frame:

| Size | Vulkan video decode only (A1 / A2) | A/A spread | Vulkan video decode plus wgpu texture import |
| --- | --- | --- | --- |
| 1920x1080 | 0.590 / 0.591 | 0.098 | 0.600 |
| 2176x1632 | 1.004 / 1.004 | 0.107 | 1.034 |
| 3840x2160 | 2.206 / 2.167 | 0.128 | 2.192 |

Import costs less than the A/A spread at every size for HEVC. There is no HEVC row for the opaque fd route, because the NVDEC route benchmark (`nvidia_wgpu_routes`) feeds H.264 only, so this change makes no claim that HEVC beats or loses to the opaque fd route.

A decode GPU that is not the display GPU (an integrated plus a discrete device) is the application's decision. The frame says which device it lives on, `import_to_wgpu` refuses a wgpu device with another identity, and the application then either copies through host memory (`OutputPreference::Cpu`, then `write_texture`) or opens the decoder on its display adapter with `DeviceTarget`. The crate has no code that picks between them.

GPU tests need `HWMEDIA_GPU_TESTS=1` and `HWMEDIA_VULKAN_PCI` set to the bus id of the GPU under test (GPU1 is `0000:21:00.0` here), run through `gpu-run 1`. Exact command: `HWMEDIA_GPU_TESTS=1 HWMEDIA_VULKAN_PCI=0000:21:00.0 NVD_GPU=1 ~/.agents/bin/gpu-run 1 -- <wgpu_import_linux binary>`. `NVD_GPU` is the DRM render node index of that GPU (renderD129 is 1), which makes the NVIDIA VA-API driver export from the same GPU Vulkan uses. The VA-API case runs in its own child process of the test binary (the test derives `NVD_GPU` itself and gives the child the full CUDA device list), with a 60 s deadline after which the parent kills it by pid and prints `CUDA_VISIBLE_DEVICES`, `NVD_GPU`, `HWMEDIA_VULKAN_PCI` and the driver version. Measured on the RTX PRO 6000 pair, driver 595.112.07: 10 of 10 green for the whole binary (7 tests, about 2.3 s), 10 of 10 for the VA-API test alone (about 1.3 s) and 10 of 10 for the Vulkan importer tests alone. In one process the NVIDIA VA-API decode wedges in vaSyncSurface when a Vulkan device and an NVENC session exist beside it, which is why the child process exists (issue 2036).

## D11. One crate

`hwmedia` is the only published crate. The core types, errors, capability query and traits sit at the top level (`hwmedia::VideoDecoder`, `hwmedia::Backend`, `hwmedia::Codec`). Each backend is a module compiled only on its platform: `apple` (macOS, iOS), `android`, `windows`, `web` (wasm32), and on Linux `nvidia` (64 bit only), `vaapi`, `v4l2` and `webos`. Target specific dependencies in `Cargo.toml` mean a build pulls in only what its platform needs. The fake backend is `hwmedia::fake`, the conformance suite is `hwmedia::conformance` (feature `conformance`), the wgpu import is `hwmedia::wgpu_import` (feature `wgpu`). The old per platform crates (`hwmedia-core`, `-apple`, `-android`, `-windows`, `-linux`, `-web`, `-webos`, `-v4l2`) no longer exist and their names are not needed.

Features `nvidia`, `vaapi`, `v4l2` and `webos` are on by default. A build with one off compiles and the capability query does not list it.

Auto detection: `hwmedia::backend()` (also `default_backend()`) returns the one OS backend on Apple, Windows, Android and the web. On Linux it returns `LinuxBackend`, which probes NVIDIA, then VA-API, then V4L2, then webOS NDL, each loaded at run time with dlopen, and merges their capabilities. Each entry names its implementation (`Hardware`, `NotHardware`, `Unverified`) and its `provider`. An open call goes to the first part whose capability check passes for the codec, profile and size. `Unverified` means a path that has not been proven as hardware (V4L2 today): it is listed, and it is opened only when the config sets `allow_not_hardware`. When no part has it the answer is `Unsupported` or `NoHardware` with the reason. There is never a software fallback. Explicit selection stays available for tests and implementers: `hwmedia::nvidia::backend()`, `hwmedia::vaapi::backend()` and the same for the other modules.

The published package holds the sources, examples and the small fixtures that unit tests include. Integration tests, large fixtures and the fake NDL library stay in the repository and run from a checkout.

## D12. Fake backend and conformance

The fake backend is scripted and deterministic. It has no thread and no clock. A script sets the capability set, the latency in poll calls, the input and output queue sizes, the depth of reordering by pts, and the index of a chunk at which to fail. The conformance suite is a function that takes a backend factory and a set of configs and checks the contract of D2 on every kind the configs name. Real backends run the same suite on their own hardware in their slices.

## D14. Linux NVIDIA backend

Location: `crates/hwmedia/src/nvidia/`. `LinuxBackend` holds a list of parts (NVIDIA now, VA-API beside it) and merges their capabilities. An open goes to the first part whose capability check passes. With no part it answers `NoHardware`, so a machine without the driver starts normally.

1. Bindings: `kodecs-nvenc` (MIT) for the raw NVENC and NVDEC types and the dlopen of `libnvcuvid`. Its safe encoder wrapper is not used because it refuses a missing config on reconfigure and hides the caps calls we need, so `encode_api.rs` loads `libnvidia-encode` itself and calls the function table. CUDA comes from `cudarc` with dynamic loading, so nothing links against the driver.
2. Caps: decode comes from `cuvidGetDecoderCaps` per codec, chroma and bit depth. Encode comes from the NVENC caps per codec GUID (size, 10 bit, 4:4:4, rate control mask, temporal layers, profile GUIDs). `max_frame_rate` and `max_instances` stay 0 because the driver reports neither: the instance limit is measured lazily on the first open that needs it, never in the probe.
3. Device: `HWMEDIA_NVIDIA_ORDINAL` picks the CUDA device, default 0.
4. Each instance owns one worker thread with bounded input and output queues (`queue.rs`). `reset` bumps a generation so work already inside the driver is dropped when it returns. `close` and drop join the thread.
5. Encoder: P1 preset, ultra low latency tuning, no B frames, no lookahead, so one frame in is one chunk out. Key requests use FORCEIDR with SPS and PPS output. CBR, VBR and constant quality map to the config. Input is CPU NV12, P010, planar 4:4:4 (`I444`) or 4:4:4 10 bit (`I444P16`, samples in the high bits). Output is Annex B. Each chunk carries `temporal_layer` when more than one layer is configured. Instance limits are measured lazily, on the first open that asks for one, by opening sessions up to a bound of 32; a limit of 0 means the driver refused none within the bound, and the open answers `ResourceLimit` through a process wide slot counter once the measured count is held. On GPU1 the driver refuses none within the bound for every codec, so the table says 0 and opens stay open (GPU1, driver 595.112.07). Measured on GPU1: encode takes 4:4:4 for H.264 and HEVC, 10 bit for HEVC and AV1, and temporal layers only for H.264 (up to 4); the HEVC and AV1 encoders accept the layer setting but report layer 0 for every chunk, so the table says 1 for them. Constant quality uses constant QP, and the bitrate target is ignored in that mode. Decode takes 4:4:4 for HEVC only.
6. Decoder: parser callbacks feed `cuvidDecodePicture`, frames are copied to CPU NV12 or P010. `flush` sends end of stream to the parser and then `Flushed`.
7. Native output: `OutputPreference::Native` keeps the mapped CUDA surface as `FrameData::Native` of kind `CudaDevice` (`CudaDeviceFrame`: device pointer, pitch, format, planes with offset, row bytes and rows). The frame holds the decoder alive and unmaps the surface when the last clone drops, so frames outlive the decoder. The decoder is created with 32 output surfaces in this mode, so at most that many frames can be held at once before the decoder stalls. Proven on GPU1 for H.264, HEVC and AV1: each frame is copied back from the device and equals the CPU decode byte for byte (`crates/hwmedia/tests/nvidia_native.rs`).

7. Not done, filed as the follow up #1982: CUDA device frames, DMABuf export and native encoder input. `OutputPreference::Native` answers `Unsupported`, and the encoder refuses native frames.
8. Library names come from a `Libraries` value (`probe.rs`), so a test can point the probe at a name that does not exist. A missing libcuda gives `NoHardware`. A missing libnvcuvid or libnvidia-encode drops that direction from the caps and its open answers `Unsupported`.
9. Encode input formats from the driver are checked: NV12 gates 8 bit and P010 gates 10 bit.
10. Native encoder input: a CUDA device frame (NV12 or P010 matching the config) is registered with `nvEncRegisterResource` as a CUDA device pointer and mapped, so the encoder reads it with no host copy. NVENC reads chroma at pitch times height, so a frame whose chroma plane is anywhere else is refused with `Unsupported` (the driver answers status 23 to a registration with another height, measured). Other native kinds are `Unsupported`. Proven on GPU1 at 640x360, 20 frames of noisy gradient: encode, decode on NVDEC and compare luma and chroma to the source. The floor is the host copy encode of the same frames on this machine: H.264 35.518 dB, HEVC 34.793 dB, AV1 39.373 dB, and native input scored the same and produced byte identical chunks in all 20 of 20 for each codec (`crates/hwmedia/tests/nvidia_native_encode.rs` asserts native is within 0.1 dB of the host copy).
11. Library route into wgpu, feature `wgpu` (`nvidia/bridge.rs`, `nvidia/bridge_gpu.rs`). `NvidiaBackend::wgpu_bridge(&device, &queue)` returns a `CudaWgpuBridge` for an application owned wgpu Vulkan device on the same GPU (a conflicting device identity is refused). `bridge.convert(frame)` takes a Native CUDA `VideoFrame` and returns a `BridgedFrame`: an `ImportedFrame` with an R8 luma and an RG8 chroma plane texture, the pts, duration, colour and HDR fields, and the route taken (`BridgeRoute::OpaqueFd` or `PinnedCpu`). It is additive: no existing type changed and `FrameData` has no new variant, because the result is wgpu textures and not an OS object, so it sits beside `ImportedFrame` and not inside `FrameData`. The first route, per decoder size, is a pool of plane pairs made with `cuMemCreate` (POSIX fd), exported, imported into Vulkan as `OPAQUE_FD` linear images and wrapped with `texture_from_raw`, filled by two `cuMemcpy2DAsync` device to device copies on a private stream that is synchronised before `convert` returns. The decoder surface (the 32 mapped output surfaces bound the frames in flight) is held by the input frame and unmapped when `convert` returns, which is after the synchronised copy, so the surface outlives the copy and goes back to the decoder as early as it can. When `cuMemCreate`, the Vulkan import or the copy is refused, the frame takes the second route: a device to pinned host copy and `write_texture` into pooled textures. A refused create stops the opaque attempts for that size. A pool slot returns on drop of the `BridgedFrame`, a pool holds `frames_per_size` pairs (default 8, `wgpu_bridge_with_pool`), and when all are held `convert` answers `ResourceLimit` and the frame is dropped, so the caller keeps frames only as long as it renders them. `bridge.stats()` counts frames per route, refusals and the last refusal text. Measured on GPU0 (RTX PRO 6000, driver 595.112.07, load average 12 to 16, 5 alternating rounds, `crates/hwmedia/tests/nvidia_bridge.rs`): H.264 1080p library opaque route 613 fps against pinned CPU 494 and 503 fps (A/A 1.7 percent; an earlier run gave 595 against 458 and 527), HEVC 1632p 426 to 472 fps against 247 to 346 fps (A/A 5.1 and 26.4 percent, noisy under the load). Every frame of H.264 1080p and HEVC 1632p read back through wgpu equals the CPU decode byte for byte on both routes, and with the stream synchronisation removed the pinned route test failed with 28 of 30 frames differing (the two opaque route tests still passed without it in that run, because the readback comes long after the copy, so only the pinned test catches it; the synchronisation stays because nothing else orders the copy before the caller's first read). Lumina maps `BridgedFrame::imported.planes` to its two plane surface and keeps its CPU upload when `route` is `PinnedCpu` or `convert` errors.

Measured on the RTX PRO 6000 Blackwell (driver 595.112.07), from `cargo run -p hwmedia --example caps` on GPU1:

| dir | codec | max size | notes |
| --- | --- | --- | --- |
| decode | h264 | 8192x8192 | |
| decode | hevc | 8192x8192 | |
| decode | vp8 | 4096x4096 | |
| decode | vp9 | 8192x8192 | |
| decode | av1 | 8192x8192 | |
| encode | h264 | 4096x4096 | |
| encode | hevc | 8192x8192 | |
| encode | av1 | 8192x8192 | |

`max_frame_rate` and `max_instances` are 0 for every row: the driver reports neither, and a zero leaves the limit open (D7).

The shared conformance suite runs on this backend through `Subject.real` (`RealStreams`: a valid key chunk and a real frame supplier). The fake keeps its zero byte mode. On GPU1 all 21 cases pass for H.264, HEVC and AV1 (`crates/hwmedia/tests/conformance_nvidia.rs`). The key chunk is the first access unit of a committed ffmpeg made stream (`crates/hwmedia/tests/fixtures/nvidia/`: 320x240, 10 frames, a key frame every 5, from `libx264`, `libx265` and `libaom-av1` with ffmpeg 7.1.5, plus the `framecrc` of the ffmpeg decode). `nvidia_streams.rs` decodes each whole stream on NVDEC and compares every frame's checksum to the ffmpeg software decode: all 10 frames of each codec match exactly.

GPU tests run only with `HWMEDIA_GPU_TESTS=1` and must be started through `gpu-run 1`.

## D15. Apple VideoToolbox backend

Location: `crates/hwmedia/src/apple/`. Bindings: `objc2-video-toolbox`, `objc2-core-media`, `objc2-core-video`, `objc2-io-surface` (Zlib OR Apache-2.0 OR MIT). `video-toolbox` and `shiguredo_video_toolbox` were not used: the objc2 family is the same one the audio slice will use and exposes the property and callback calls we need.

1. Hardware only: decoder sessions pass the Enable and Require hardware decoder specifications, encoder sessions pass Require, and an encoder session must also report `UsingHardwareAcceleratedVideoEncoder` true or it is dropped. The iOS simulator therefore reports no decode and no encode entries (measured on the iOS 18.1 simulator: `no codec is supported in hardware or otherwise`).
2. Probe: sizes, profiles and levels come from trial sessions (decode trials use a stream from our own encoder, ProRes uses a bare format description). Rate control modes and temporal layers come from which properties a trial session accepts. `max_instances` is the number of hardware sessions opened before creation fails, capped at 32 (`INSTANCE_PROBE_CAP`); reaching the cap reports 0 (open). On the M1 Pro: encode 31 for H.264 and HEVC, decode reached the cap so it is left open. Opens beyond the limit answer `ResourceLimit` through a process wide slot counter.
3. Order: VideoToolbox returns frames in decode order even when samples carry decode timestamps. The decoder holds frames in `reorder.rs` and releases the lowest pts once no earlier pts is in flight and the held count exceeds the depth. The depth is the larger of the SPS or HEVC SPS declared reorder depth (`sps.rs`: `max_num_reorder_frames` for HEVC, `max_num_reorder_frames` or the VUI bitstream restriction for H.264) and the depth learned from submitted timestamps (how many submitted frames had a higher pts than the one arriving). No fixed fallback number exists. Flush releases everything.
4. Frames: native output is a `CVPixelBuffer` with IOSurface backing (`io_surface_handle` returns the surface), CPU output is NV12 or P010 copied on request. A native frame is accepted as encoder input without a copy. ProRes decodes to P010.
5. Temporal layers: the probe reports 1 on this Mac, so `temporal_layers` of 2 is refused as `Unsupported` for H.264 and HEVC. Layered output was therefore not exercised; the tests accept either a refusal or output that carries temporal ids.
6. AV1: this chip has no hardware AV1 decoder, so no AV1 entry exists and opens answer `Unsupported`. AV1 decode is unverified on hardware that has it.
7. ProRes decode: four real frames from `prores_ks` (4:2:2 10 bit, 160x96) decode at the right size and pts, luma within 1 code of ffmpeg's decode (measured worst 1, mean 0.18). No ProRes encode.

## D17. Windows Media Foundation backend

Location: `crates/hwmedia/src/windows/`. It compiles to the empty backend off Windows. Bindings: the `windows` crate (MIT OR Apache-2.0).

1. Probe (`probe.rs`, `mfprobe.rs`): video decode comes from the D3D11 video device (`CheckVideoDecoderFormat` and `GetVideoDecoderConfigCount` per DXVA profile, NV12 for 8 bit and P010 for 10 bit, over a size ladder up to 8192x8192) and then needs a D3D11 aware decoder MFT that accepts the device manager. Video encode comes from `MFTEnumEx` with the hardware flag, and the size is the largest `SetOutputType` that the MFT accepts. Rate control modes are the ones `ICodecAPI::SetValue` accepts. `max_frame_rate` and `max_instances` stay 0. The adapter is the first non software DXGI adapter, or `HWMEDIA_WINDOWS_ADAPTER`.
2. Decode through DXVA is reported `Hardware` even when the decoder MFT is the Microsoft one (`Microsoft H264 Video Decoder MFT`, `HEVCVideoExtension`, `VP9VideoExtensionDecoder`): those are software shells that drive the GPU, and `MFTEnumEx` does not flag them hardware. The probe notes (`hwmedia_windows::probe_notes()`) record which MFT and whether it was enumerated as hardware. An MFT that hands back a system memory sample instead of a D3D11 surface is refused with `NoHardware`.
3. Encode: only the vendor hardware MFTs (`NVIDIA H.264 Encoder MFT`, `NVIDIA HEVC Encoder MFT`, both async). H.264 and HEVC, NV12 input, low delay settings, no B frames, key requests through `CODECAPI_AVEncVideoForceKeyFrame`, CBR, VBR (peak constrained) and constant quality. Output is Annex B, or length prefixed on request. Parameter sets are read from key chunks and attached as side data. AV1 and VP9 encode have no hardware MFT on this machine.
4. Instances: one worker thread per instance (`queue.rs`, bounded queues, a generation counter for reset, join on close), COM initialised on that thread. Async MFTs are driven by polling `IMFMediaEventGenerator` with no wait (`mftrun.rs`), sync MFTs by `ProcessInput` and `ProcessOutput`. `reset` sends `MFT_MESSAGE_COMMAND_FLUSH` and a new start of stream. `flush` sends drain and waits for the drain event.
5. Decode order: the MFT already returns frames in presentation order, so there is no reorder layer here. A stream of repeated IDR frames with shuffled timestamps comes back in decode order, so the conformance subject sets `decoder_outputs_sorted: false`.
6. Frames: `OutputPreference::Cpu` and `Any` copy NV12 or P010 through a staging texture. `Native` copies the surface into a texture with `D3D11_RESOURCE_MISC_SHARED` and returns its `GetSharedHandle` as `D3d11SharedHandle`; the texture lives as long as the `NativeFrame` owner. The legacy shared handle is not an NT handle, so the caller opens it with `OpenSharedResource`. Encoder input is CPU NV12 only.
7. Audio: AAC through the Microsoft AAC MFTs, reported `NotHardware` (no hardware audio MFT exists), so opens need `allow_not_hardware`. Input and output are 16 bit PCM. The AudioSpecificConfig comes from the encoder output type (`MF_MT_USER_DATA` after its 12 byte HE-AAC header) and goes in chunk side data; the decoder takes it from its config. Timestamps are derived from the sample count since the first input, not from the MFT.
8. Images: WIC (`wic.rs`), reported `NotHardware` for every codec because WIC codecs are system codecs. The capability list comes from enumerating the installed WIC decoders and encoders by MIME type, so HEIC and AVIF appear only when the codec packs are installed. On the test box: JPEG, PNG, HEIC, WebP and AVIF decode, JPEG and PNG encode (HEIC encode exists in WIC but is not offered). Decode gives RGBA8. Encode takes RGBA8 and writes JPEG or PNG.

Measured on the Windows test box (RTX 2060, driver 591.86), from `cargo run -p hwmedia --example windows_caps`:

| dir | codec | max size | notes |
| --- | --- | --- | --- |
| decode | h264 | 4096x4096 | DXVA, 8 bit |
| decode | hevc | 8192x8192 | DXVA, 8 and 10 bit |
| decode | vp9 | 8192x8192 | DXVA |
| decode | av1 | none | the RTX 2060 has no AV1 decode |
| encode | h264 | 4096x4096 | NVIDIA MFT |
| encode | hevc | 8192x8192 | NVIDIA MFT |

The shared conformance suite runs through `Subject.real` in `crates/hwmedia/tests/conformance_windows.rs`: all 21 cases pass for H.264 and HEVC on the RTX 2060, plus CPU gradient and native shared handle decode checks. `crates/hwmedia/tests/media.rs` covers the AAC round trip, the not hardware reporting and the WIC PNG and JPEG round trips. Unverified: 10 bit decode and encode, the iGPU path (this box has none), AV1 and VP9 decode through real streams, HEIC and AVIF round trips.

## D16. Apple AudioToolbox backend

Location: `crates/hwmedia/src/apple/audio/`. Bindings: `objc2-audio-toolbox` and `objc2-core-audio-types` (Zlib OR Apache-2.0 OR MIT), through the `AudioConverter` C API.

1. Capabilities come from the probe only. `kAudioFormatProperty_Decoders` and `Encoders` list the installed codec classes per format. Classes from the hardware manufacturer code are probed as `Hardware`, all others as `NotHardware`. Each class is trial opened per sample rate and channel count, and a codec with no working trial has no entry. On the M1 Pro (macOS 26) AAC, ALAC and Opus decode and AAC and ALAC encode exist, all as `NotHardware`, so opens need `allow_not_hardware` and answer `NoHardware` without it. Opus encode has no system codec and is `Unsupported`.
2. Output is f32 or i16, interleaved or planar, from `AudioDecoderConfig.sample_format` (default f32 interleaved). Encoder input of any of the four formats is converted: AAC takes f32, ALAC takes 16 bit.
3. One worker per instance with bounded input and output (16), the generation counter drops work after reset, and flush calls the converter with end of stream so the tail is drained.
4. Timestamps: the AAC encoder shifts its first chunk back by the converter priming frames, so the first pts is negative, and gives the last chunk the duration of the real remainder. Chunk pts follow the packet frame count. A pts gap larger than two frames starts a new stream. The decoder trims output to the chunk duration when one is set and moves pts forward when the decoder skips leading samples (Opus pre skip: 840 of 960 frames, pts +2.5 ms).
5. Side data: the encoder puts the AudioSpecificConfig (AAC) or the 24 byte ALAC config (`SideData::Raw`) on every chunk. A decoder takes the same from its config or from the first chunk, and synthesizes an AAC LC or ALAC config from rate and channels when none is given.
6. Measured on the M1 Pro: 20 of 20 runs of the shared audio suite pass for AAC and ALAC, and the round trip tests (`tests/audio.rs`) check ALAC is lossless to 1 LSB, AAC alignment within a mean error of 0.02 and Opus pitch.

The shared suite gained `run_audio` with `AudioSubject` and `AudioStreams` (generic, the fake backend passes it).

## D13. Not decided here

Demuxing, containers, playback clocks, audio output and rendering are non goals. Hardware limits, level tables and latency numbers are not written in the core: they come from probes in the slices and from measurements there.

## D18. Linux VA-API backend

The VA-API module loads libva and libva-drm with dlopen (`libloading`), so a machine without them reports an empty capability set and every open answers `NoHardware`. The code is in `src/vaapi/`. It scans `/dev/dri/renderD*`, opens the first node that initialises, and fills `CodecCaps` from `vaQueryConfigProfiles`, `vaQueryConfigEntrypoints`, `vaGetConfigAttributes` and `vaQuerySurfaceAttributes` only.

What the probe reported on the Intel UHD Graphics 770 (iHD 25.2.3, libva 2.22), before the filter to what the backend implements:

| Codec | Decode | Encode |
| --- | --- | --- |
| H.264 | 4096x4096 | 4096x4096 |
| HEVC | 16384x16384 | 16384x12288 |
| VP9 | 16384x16384 | 8192x8192 |

This GPU exposes no AV1, so AV1 stays unsupported. The backend lists only what it implements and has verified on this GPU: H.264 decode and encode, HEVC Main decode and encode, and VP9 profile 0 decode. VP9 encode is reported by the driver but has no instance code, so it is left out of `capabilities()` and `open_*` answers `Unsupported`. HEVC Main 10, the HEVC range extension profiles and VP9 profiles 1 to 3 are filtered out of the entries for the same reason.

The shared conformance (`crates/hwmedia/tests/conformance_vaapi.rs`) runs for H.264 and HEVC with `Subject.real` on the UHD 770, 22 of 22 checks each. VP9 has no encoder to feed the shared conformance, so `crates/hwmedia/tests/vaapi_vp9.rs` covers it. `LinuxBackend` holds the NVIDIA and VA-API backends as parts, tries them in that order, and drops duplicate capability entries when merging. Every VA-API hardware test needs `HWMEDIA_VAAPI_TESTS=1` and fails with the missing capability row when that is set and the probe lacks it.

All VA-API backends in a process share one `VADisplay` per render node (`Device::shared`). Two displays initialised on the same node and used from two threads made the iHD driver segfault in about 1 of 16 parallel conformance runs; with one shared display it ran 250 times without a crash.

The H.264 decoder parses SPS, PPS and slice headers itself and keeps the DPB, reference lists, memory management operations and picture order count in the backend. It releases frames in presentation order using the VUI reorder depth, or the level DPB size when the stream gives none. Interlaced and field coded streams, slice groups and bit depths above 8 are refused. Output is a DMABuf `NativeFrame` (DRM fourcc and modifier from `vaExportSurfaceHandle`) or CPU NV12 when the config asks for it. The encoder writes the SPS, PPS and slice headers as packed headers, uses one reference frame, honours key frame requests and takes rate control as the driver reports it (CBR, VBR, CQP). It takes CPU NV12 frames.

The HEVC decoder (`vaapi/hevc.rs` for the syntax, `vaapi/hevc_decoder.rs` for the instance) parses SPS, PPS, slice segment headers, short term reference picture sets including inter RPS prediction, long term entries, prediction weights and scaling lists (sent to the driver in raster order). It derives picture order count, applies the RPS to the DPB, skips RASL pictures after a CRA that starts decoding, and fills the `RefPicList` indices into `ReferenceFrames` itself. Output follows `sps_max_num_reorder_pics` and `sps_max_latency_increase`. `slice_data_byte_offset` is the header length after emulation prevention removal, plus the two byte NAL header, as the iHD driver expects. The check is `tests/fixtures/hevc_b.h265`, an x265 stream with B frames, against `hevc_b.nv12`, its reference decode: all 24 frames are bit exact. Exact comparison is the right test because HEVC decoding is fully specified, so any conforming decoder gives identical output.

The HEVC encoder (`vaapi/hevc_encoder.rs`) writes VPS, SPS, PPS and slice headers as packed headers with a 64x64 CTB, 8x8 minimum CB, one reference picture and P pictures coded as B slices with the same picture in both lists, as low power encoders need. The iHD low power encoder sends CU level QP deltas down to 8x8 under CBR and VBR, so the PPS must set `diff_cu_qp_delta_depth` to 3 (log2 CTB minus log2 minimum CB). With depth 0 the stream still decodes but reads the deltas at the wrong depth, and luma PSNR fell from above 50 dB to about 20 dB while the bitrate setting had no effect. The round trip test encodes 20 frames at 330x250 in CBR, VBR and CQP, decodes them with the VA-API HEVC decoder and requires luma PSNR above 40 dB on every frame.

The VP9 decoder (`vaapi/vp9.rs`, `vaapi/vp9_decoder.rs`) parses the uncompressed header, splits superframes, keeps the eight reference slots, loop filter deltas and segmentation state, and computes per segment quantizer scales and loop filter levels from the libvpx tables. Hidden frames update slots without output, and show existing frame outputs a slot. The check is `tests/fixtures/vp9_alt.ivf`, a two pass libvpx-vp9 stream at 330x250 with alt reference frames in superframes, against `vp9_alt.nv12` from the ffmpeg decoder: all 20 frames are bit exact, which again is the expected result for a fully specified decoder.

## D19. Apple images

The `apple` module opens image decoders and encoders on ImageIO. At backend creation it reads `CGImageSourceCopyTypeIdentifiers` and `CGImageDestinationCopyTypeIdentifiers` and lists JPEG, PNG, HEIC and AVIF only where the OS names the type, so AVIF appears only on OS versions that have it. ImageIO is a system codec and does not report which block did the work. HEIC is marked `Hardware` only when VideoToolbox reports a hardware HEVC path (`VTIsHardwareDecodeSupported` for decode, the encoder list flag for encode, macOS only). JPEG, PNG and AVIF are always `NotHardware`, so they open only with `allow_not_hardware`. Without it the answer is `NoHardware`.

Decoded images are CPU frames: RGBA8 (straight alpha, full range, sRGB transfer, identity matrix) or NV12 (BT.709 matrix, limited range). Primaries are Display P3 when the source image is tagged that way, else BT.709. The NV12 conversion is done on the CPU after ImageIO decodes, because ImageIO has no YUV output. An encoder takes RGBA8 or NV12 CPU images of the size it was opened for and `quality` 1 to 100 maps to the lossy quality key. Native output is `Unsupported`. Each submitted chunk is one whole image and produces one output, so the instances are a plain queue with no worker thread.

Verified on the M1 Pro, macOS 26 (2026-11): fmt and clippy with warnings denied for the Apple, hwmedia and core crates; `apple_images` 7 of 7 passing in 20 of 20 runs (JPEG, PNG, HEIC, AVIF image conformance cases on the real backend, plus PNG alpha and Display P3 round trips within 2 levels); the fake backend image cases still pass; `hwmedia` builds for `aarch64-apple-ios` and `aarch64-apple-ios-sim` with the conformance feature. The probe on this machine: HEIC decode and encode `Hardware`; JPEG, PNG and AVIF decode and encode `NotHardware`; AVIF encode is present on this OS. Image entries carry no size or rate limits. `AppleBackend` in `backend.rs` serves images by delegating to `ImageBackend` in `imageio.rs`.

Not verified: running on an iOS device or simulator (only the builds were done, no simulator was booted); HEIC and AVIF behaviour on older macOS versions; HEIC round trips with alpha, which the suite does not cover; whether ImageIO really uses the hardware HEVC block, since the OS does not say.

## D20. Android MediaCodec backend

Location: `crates/hwmedia/src/android/`. The crate is `#![cfg(target_os = "android")]` and its dependencies sit under the android target table, so it is an empty crate elsewhere. Bindings: `ndk-sys` (MIT OR Apache-2.0) for the raw `AMediaCodec`, `AMediaFormat`, `AImageReader` and `AHardwareBuffer` calls. The `ndk` crate wraps the same calls and was read: its `MediaCodec` borrows buffers from the codec with lifetimes that do not fit a worker that owns the codec, and its async callback needs API 28 in every build. `mediacodec` (MIT, 0.1.2, 2022) goes through JNI and needs a Java VM, which this crate must not need at run time. So `ffi.rs` is a thin wrapper of our own over `ndk-sys`. Symbols newer than the build API level (`AMediaCodecStore_*`, `ACodecVideoCapabilities_*`, `AImageDecoder_*`, `AndroidBitmap_compress`) are resolved with `libloading` at run time, so one binary runs on older devices.

1. Probe (`probe.rs`): candidates per MIME type come from `AMediaCodecStore_findNextDecoderForFormat` and the encoder twin (API 36) with `AMediaCodecInfo_getMediaCodecInfoType`: `HARDWARE_ACCELERATED` is `Hardware`, `SOFTWARE_ONLY` and `SOFTWARE_WITH_DEVICE_ACCESS` are `NotHardware`. Below API 36 the default codec for the type is created and its name is classified: `OMX.google.*`, `c2.android.*`, `c2.google.*` and goldfish emulator codecs are `NotHardware`, anything else `Hardware`. Sizes come from trial `configure` calls over a size ladder (and the API 36 video capability ranges when present), audio sample rates from trial configures. A codec the trial refuses has no entry. Profiles and levels, bit depths above 8, temporal layers and `max_instances` stay unreported on older APIs, so those limits are left open (D7).
2. Mode: sync buffer mode on one worker thread per instance (`engine.rs`, `queue.rs`), with bounded input (4) and output (8) queues, a generation counter for reset and join on close. The async callback mode was not used: the NDK delivers it on its own thread, and a poll queue gives the same shape on every API level, so there is one path to test.
3. Order: MediaCodec returns frames in presentation order, so there is no reorder layer. `flush` queues end of stream, drains to the end of stream flag, then recreates the codec: a codec that has seen end of stream refuses `start` after `AMediaCodec_flush`, and a new codec object is the one path that worked. The encoder asks for no B frames, so one frame in is one chunk out.
4. Video: H.264, HEVC, VP8, VP9 and AV1 map to their MIME types. Input is Annex B, or length prefixed (converted to Annex B). CPU output is NV12 or I420 with stride and slice height removed and the crop rect applied, the other CPU format is converted. Encoder input is NV12 or I420 CPU frames, padded to the stride the codec reports. Output chunks are Annex B (or length prefixed on request) and carry parameter sets as side data, and the codec config buffer is prepended to key chunks that lack them.
5. Native: `OutputPreference::Native` creates an `AImageReader` (YUV_420_888, GPU sampled usage), gives its window to the decoder as the output surface, renders each buffer and returns the image's `AHardwareBuffer` as `NativeKind::AHardwareBuffer`. The frame owns a reference and releases it on drop. Encoder native input is not offered.
6. Audio: AAC and Opus through MediaCodec with 16 bit PCM. AAC takes the AudioSpecificConfig from the config or builds an LC one, and puts the encoder config buffer on every chunk. Opus uses an `OpusHead` built from the config as `csd-0` with the pre skip and 80 ms pre roll as `csd-1` and `csd-2`, and the encoder stamps chunks from the first input pts in 20 ms steps. Output sample format follows `AudioDecoderConfig.sample_format`.
7. Images: the NDK `AImageDecoder` decodes JPEG, PNG and WebP to RGBA8 or NV12 (API 30), and `AndroidBitmap_compress` encodes JPEG and PNG from RGBA8 or NV12. All image entries are `NotHardware`: these are system codecs and the NDK does not say which block ran. Opens need `allow_not_hardware`.

Tests: `crates/hwmedia/tests/conformance_android.rs` runs the shared video, audio and image suites through `Subject.real`. `scripts/android-test.sh` builds it with `cargo ndk`, pushes the binary with `adb` and runs it with `adb shell`, so no Java or instrumented app is used. The emulator runs headless as a named systemd unit: `emulator -avd hwmedia1977 -no-window -no-audio -no-snapshot -gpu swiftshader_indirect`, system image android-34 google_apis x86_64. On the Google TV android-36 image the goldfish decoders configure and start fine with only mandatory keys, but they exhaust after about 20 open instances (media status -10000), so the h264, hevc and vp9 conformance tests print a SKIPPED line with the reason when the selected decoder is NotHardware and only a device runs them.

Measured on that emulator (API 34, x86_64 on KVM), with the backend built for API 30:

| dir | codec | max size | implementation |
| --- | --- | --- | --- |
| decode | h264, hevc, vp8, vp9, av1 | 3840x2160 | NotHardware |
| encode | h264 | 2560x1440 | NotHardware |
| encode | hevc, vp8, vp9, av1 | 1920x1080 | NotHardware |
| audio | aac, opus both ways | 2 channels | NotHardware |
| image | jpeg and png both ways, webp decode | none | NotHardware |

Every codec on the emulator is a Google software codec and the probe reports it as `NotHardware`, so the tests open with `allow_not_hardware`, and a test checks that the open is refused without it. The shared video suite passes every case for H.264, HEVC and VP9 on the emulator, the audio suite passes for AAC and Opus, the image suite for JPEG and PNG, and a native decode returns an `AHardwareBuffer`.

Not verified: any real phone or tablet. No hardware codec was exercised, so the hardware classification on real devices (API 36 store info and the vendor name rules below it), vendor quirks (stride and slice height, colour formats other than NV12 and I420, B frames, key frame requests), native frames on a real GPU path, 10 bit and HDR, and AV1 encode on hardware are unverified. The API 36 store probe was not run: the emulator image is API 34.

## D21. Presented output for TV decoders

The facts below come from the vendors' own documentation (the webOS native media guide for LG, the Tizen WASM Player features page for Samsung). Nothing here has run on a TV yet.

Problem: on LG webOS and Samsung Tizen the application feeds encoded packets and the TV decodes and shows them. LG puts the picture on its own layer under the application UI (the app leaves a transparent hole and places a rectangle, with an exported window on webOS 5 and later or ACB on webOS 4) and never hands out a decoded frame. Samsung renders to an HTMLMediaElement or, optionally, to an OpenGL video texture that the application draws. A decoder that can only present has no frame to poll, so D2 and D5 alone cannot describe it. The shape is decided here so that no TV backend needs a private escape hatch.

Decision: a decoder opened for presentation is a second kind of instance beside the frame decoders. It has the same five calls as every instance (D2) and the same rules, but its output type is `PresentEvent`, not a frame.

```rust
pub enum PresentEvent { Started, FirstFramePresented { pts_us: i64 }, Ended }

pub trait PresentedInstance: Instance<Input = Chunk, Output = PresentEvent> {
    fn target(&self) -> &PresentTarget;
    fn set_target(&mut self, target: PresentTarget) -> Result<()>;
}

pub type PresentedVideoDecoder = dyn PresentedInstance;
pub type PresentedAudioDecoder = dyn PresentedInstance;
```

The instance has no output queue of frames. `poll` returns `Event::Output(PresentEvent)`, `Flushed`, `NeedMoreInput` and `Error`. `Started` comes once when the platform begins playing, `FirstFramePresented` once with the pts of the first picture or sound that reached the screen or speaker, and `Ended` after the platform has presented everything submitted before a `flush`, just before `Flushed(id)`. A mid stream platform error is `Event::Error` and fails the instance as in D2 rule 10. `reset` drops queued input and starts the presentation over, so `Started` and `FirstFramePresented` come again. Back pressure, key chunk first, close and drop rules are the D2 rules unchanged.

1. Open: `Backend::open_presented_video_decoder(PresentedVideoDecoderConfig)` and `open_presented_audio_decoder(PresentedAudioDecoderConfig)`. Each config holds the ordinary decoder config, a `PresentTarget` and a `ClockOwner`. The capability check runs first, as for every open.
2. Target: `PresentTarget` is a typed enum, so a backend names what it takes and refuses the rest with `Unsupported`.

| Variant | Meaning | Expected user |
| --- | --- | --- |
| `Default` | The platform's own output, no placement. Audio always uses this. | LG and Samsung audio |
| `Layer { window, x, y, width, height }` | A rectangle on the platform video layer, in application pixels, with the exported window id where the platform needs one. | LG webOS |
| `HtmlElement(id)` | The id of a media element or canvas in the page. | Samsung Tizen, web |
| `GlTexture(id)` | An OpenGL texture the platform renders into and the application draws. | Samsung Tizen option |
| `Tunnel { audio_session_id, window }` | A tunneled MediaCodec decoder: the audio session id of the `AudioTrack` that carries the clock, and the `ANativeWindow` pointer as a number. Both must be non zero. | Android TV |

   `set_target` moves or resizes the picture while it plays. Each backend documents which variants it takes and what the numbers mean. Zero sizes, an empty element id and texture 0 are `InvalidConfig` in the core, before the backend sees them.
3. Clock: `ClockOwner::Platform` is the normal TV mode. The platform runs the playback clock, the API passes `pts_us` through for the application to read back in `FirstFramePresented`, and the application must not expect any pacing from `submit`. `ClockOwner::Application` is the low latency mode: the application owns the clock, the platform shows each chunk as soon as it is decoded and does not wait for its pts. A backend lists the clock owners it implements in its capability entry. Asking for one it lacks is `Unsupported`. The core does not run a clock or sleep (D13 and the non goals).
4. Audio: `Presented` applies to audio. LG NDL DirectMedia and Samsung's player play audio themselves, as PCM or as compressed passthrough, so the application never sees PCM. A presented audio decoder config may not ask for a sample format (`InvalidConfig`), and the capability entry says `present` for that codec, which states in one word that the audio is not decoded to PCM for the application. Mixing it with application audio is the application's job and is outside this crate.
5. Capability: each `CodecCaps` has `output: OutputModes`, with `frames: bool` and `present: Option<PresentCaps>`. `PresentCaps` lists the target kinds and clock owners. The default of `CodecCaps::new` is frames only, so every existing backend is unchanged. `Capabilities::can_deliver_frames(media, codec)` and `can_present(media, codec)` answer from the decode entries. `Capabilities::table()` prints a `frames`, `present` or `both` column.
6. Check: `ConfigInfo::delivery()` is `Frames` for every existing config and `Present` for the presented configs. `Capabilities::check` skips an entry that does not allow the delivery asked for, and the refusal says what the entry is ("present only, Frames was asked for"). The presented configs also check target kind and clock owner against the entry, and the ordinary decoder limits (size, profile, bit depth) are checked as for a frame decoder.
7. No silent fallback: a present only codec asked for frames through `open_video_decoder` or `open_audio_decoder` is `Unsupported` from the `Capability` layer, never a software decode and never a hidden readback of the picture. A frames only codec asked to present is `Unsupported` the same way. A downstream player that needs frames asks `can_deliver_frames` and refuses or uses its own decoder when the answer is no, which is its choice and not this crate's. A TV only player asks `can_present`.
8. Implementation: a presented config sets `decoder.output` to `Any` only, because there is no frame output to choose (`InvalidConfig` otherwise). A backend that offers both frames and present on one codec lists one entry with `both`, or two entries, and the open path picks the entry that allows the delivery.

Conformance (`conformance::run_presented` with `PresentedSubject`): the suite cannot compare pixels, so it checks events, counts and refusals. Twelve cases: a frame request on a present only codec is `Unsupported` (and `can_deliver_frames` agrees with the subject); the same for audio and PCM; an unknown codec is refused; an invalid target, a target kind the backend lacks and a clock owner it lacks are refused; `Started`, `FirstFramePresented` with the first pts and `Ended` each arrive once and in that order around a flush; reset starts the presentation again from the new pts; submit, flush, reset and `set_target` after close fail with `InvalidState` and `close` is idempotent; a delta chunk first is refused; back pressure returns the input; `set_target` takes effect; drop releases the instance slot; and audio presents. A real backend runs the same suite on the TV and adds its own check that the picture is on screen, which only a person or a camera can confirm.

Fake backend: the capability entry's `output` field decides what the fake does. A presented open on an entry that presents gives a `FakePresented` with no thread and no clock, which follows `Script` (latency in polls, input capacity, scripted failure at a submit index) and counts instance slots like the frame instances. A frame open on a present only entry is refused by the shared check. The CI runs `crates/hwmedia/tests/presented.rs` for present only, both, and latency with small queues, plus a case that the suite fails a backend that misreports frames.

Capability table example, as a webOS backend would report it (invented numbers, to show the shape; no TV has been probed):

| media | dir | codec | implementation | max size | output | targets | clocks |
| --- | --- | --- | --- | --- | --- | --- | --- |
| video | decode | h264 | Hardware | 3840x2160 | present | layer | platform, application |
| video | decode | hevc | Hardware | 3840x2160 | present | layer | platform |
| audio | decode | aac | Hardware | 6 channels | present | default | platform |

A Samsung backend would show `html element` and `gl texture` targets, and on a model that offers the texture path the same codec could be `both` only if the platform also gave frames, which today it does not.

Android TV, Sony and TCL: Sony ships Google TV or Android TV on nearly all of its models and TCL on most of them. Both decode through MediaCodec, so the existing Android backend (D20) is the path. Frame decoding is unchanged. Tunneled playback is the one presented mode: a decoder that reports `FEATURE_TunneledPlayback` gets an entry with `both` and takes `PresentTarget::Tunnel`, and a codec with no tunneling decoder is frames only. The core refuses a tunnel target on an entry whose `tunneled` flag is false. The probe also reports `secure`, `hdr` and 10 bit depth per entry, and `docs/platforms.md` has the detail and what only a real TV can confirm. Some TCL models run Roku OS and some TVs run Fire TV. Roku OS is not targeted by this project. Fire TV is Android based and uses the Android backend, unverified on hardware.

Not done here: any LG or Samsung code. The LG webOS backend, the Samsung Tizen backend and the Android TV probe note are the three follow up issues that this design unblocks. How a Rust or WASM crate reaches the webOS native media API and the Tizen WASM Player, and what `window` holds on webOS 5 and later, are for those slices to find out and write down. The LG slice is D22.

## D22. LG webOS backend

Module `webos`. It implements D21 for LG TVs and reads only what the NDL DirectMedia library exports. The facts come from the webosbrew native media guide, the `webos-userland` headers (public domain, the Unlicense) and the SS4S sources (read only, see below). Nothing here has run on a TV.

Decision on the dependency: the backend declares the NDL entry points itself and loads `libNDL_directmedia.so.1` with `dlopen` (the `libloading` crate) at run time, as the Linux NVIDIA backend does. SS4S is not a dependency. Its licence is LGPL 3.0 and the project forbids GPL code, and a C library with its own player model would not give the submit and poll shape. SS4S was used as a reference for call order and the quirks it documents. No SS4S code is copied. The `webos-userland` headers are public domain, so the struct layouts in `ffi.rs` follow them without any licence condition. The system FFmpeg is not linked.

Scope of the first slice: NDL DirectMedia only. The other three feed APIs from the guide are not implemented: playerAPIs (`libplayerAPIs.so.1`, widest format support, hardest API), NDL Esplayer (`libndl-directmedia2.so.1`, webOS 2 and early 3) and lgnc (`liblgncopenapi.so.2`, webOS 1 to 4). A library that exports none of the NDL entry points is `Unsupported`, a library that cannot be opened is `NoHardware`, and a Linux box without the library gets an empty backend (`hwmedia_webos::backend()`), never a panic.

ABI selection: the SONAME is the same on webOS 4 and 5 but the ABI is not. The backend probes symbols, not version numbers. A library that exports `NDL_DirectMediaLoad` and `NDL_DirectMediaUnload` is ABI 2 (webOS 5 and later). One that exports `NDL_DirectVideoOpen` and `NDL_DirectAudioOpen` is ABI 1 (webOS 3.5 and 4). `NDL_DirectAudioRegisterCallback` is recorded as the webOS 7 marker for six channel PCM. The webOS release string is read from `/var/run/nyx/os_info.json` for the log only.

| | ABI 1 | ABI 2 |
| --- | --- | --- |
| init | `NDL_DirectMediaInit(app_id, callback)` | `NDL_DirectMediaInit(app_id)` |
| open | `NDL_DirectVideoOpen`, `NDL_DirectAudioOpen` | `NDL_DirectMediaSetWindowId`, then one `NDL_DirectMediaLoad` for video and audio together |
| feed | `NDL_DirectVideoPlay(buf, size)`, `NDL_DirectAudioPlay(buf, size)` | the same with a `pts` argument |
| picture | `NDL_DirectVideoSetArea(x, y, w, h)` | the exported window id, set before load |
| reset | close and open again | `NDL_DirectVideoFlushRenderBuffer` |
| video | H.264 only | H.264, HEVC, VP9, AV1 |
| audio | AAC (ADTS framing) | Opus |

Capability table the backend reports (fixed by ABI, not measured per TV, see the unverified list):

| ABI | video | audio | target | clock |
| --- | --- | --- | --- | --- |
| 1 | h264 to 1920x1080, 8 bit | aac, 4 to 64 kHz, 2 channels | layer | platform |
| 2 | h264, hevc, vp9, av1 to 3840x2160, 8 and 10 bit | opus, 8 to 48 kHz, 6 channels | layer | platform |

Every entry is `present` only. `can_deliver_frames` is false for all of them, so `open_video_decoder` is refused in the capability layer. The application clock owner is not offered. Audio uses the default target and never returns PCM. PCM through NDL (`NDL_DIRECTAUDIO_PCM_INFO_T`) is not offered either, because D21 defines presented audio as compressed input.

Layer target: on ABI 2 `window` holds the exported window id (`wl_webos_exported`). When it is `None` the backend creates and owns one: `exported.rs` loads the TV's `libSDL2-2.0.so.0` at run time (no build time SDL dependency), calls `SDL_Init(VIDEO)`, opens a hidden `SDL_CreateWindow` (the TV's SDL refuses an exported window without a host window), `SDL_webOSCreateExportedWindow`, and moves it with `SDL_webOSSetExportedWindow` on `set_target`. Drop destroys the exported window, the host window and quits SDL. An id passed by the application is used as is and SDL is never touched. Because the TV's SDL segfaults when the process is not a registered webOS app, the first window creation runs in a forked probe child and a crash becomes an `Unsupported` error. The fake `fake/sdl.rs` library tests all of this. On the C4 this path is UNVERIFIED: it failed from a telnet shell, see `docs/webos.md`. NDL v2 has no rectangle call in the header, so the rectangle goes to the SDL call. On ABI 1 the rectangle goes to `NDL_DirectVideoSetArea`.

Instance model: one video and one audio instance at a time, because NDL has one global session (a second open is `ResourceLimit`). Each instance holds a bounded queue of 16 chunks. `submit` only queues. `poll` feeds the queue to NDL without blocking, holding the head back while the render queue length (ABI 2) or the free audio buffer is not enough, and it reports `Started` and `FirstFramePresented` on the first accepted chunk and `Ended` then `Flushed` once the render queue is empty (video) or the audio buffer is empty again (ABI 2 audio). On ABI 1 the drain check cannot be made and flush completes as soon as the queue is fed. The platform pts is the chunk pts minus the first pts after open or reset, in microseconds. NDL's own unit for that argument is unverified. `FirstFramePresented` is the moment NDL accepted the first chunk, not a confirmed picture on screen. Raw AAC chunks on ABI 1 get an ADTS header built from the `AudioSpecificConfig` side data. Chunks that already start with an ADTS sync word pass unchanged.

Fake library: `crates/hwmedia/src/webos/fake/ndl.rs` is a Rust `cdylib` with the same exported names, built at test time per flavour (ABI 1, ABI 2 with the callback symbol, ABI 2 without it, and a library with no NDL symbols). It records every call with its arguments, accepts failure injection per call name and exposes render queue and audio buffer levels. The backend loads it through the same `Library::new` path as the real one, using the `HWMEDIA_WEBOS_NDL` override. The tests run `conformance::run_presented` against both ABIs and check feed order, pts, flush draining, back pressure, reset, rectangle calls, ADTS wrapping, failure on init, load and play, and drop order.

Packaging: the C4 userland is 32 bit ARM soft float, so the Rust target is `armv7-unknown-linux-gnueabi` linked with the Debian cross gcc (or the webosbrew `arm-webos-linux-gnueabi` toolchain through `WEBOS_SDK`). `scripts/webos-ipk.sh` builds the `tv_check` example for it and packs an ipk with `ares-package` as a native app (`appinfo.json` of type `native`). `docs/webos.md` has the run procedure and the TV 4 findings.

Verified here (Linux, no TV): the fake library tests listed above, both conformance runs, ADTS and elementary stream splitter unit tests, the clean probe failure on a normal Linux box, `tv_check` run end to end against both fake flavours, and the workspace builds for Windows, Apple, Android and web targets with the crate empty on them.

Not verified, and needs a person at the TV: any decode on a real TV, every NDL release and SoC, whether ABI detection by symbol holds on webOS 4, 5, 6 to 11, the capability numbers (sizes, codecs, bit depth, audio rates), the struct layouts against a real library, placing the video layer (exported window and `SetArea`), `FirstFramePresented` timing, audio output and its sync with video, latency, pts units, HDR, Opus channel mapping, the ARM target and the ipk install. The tv_check program is the way to find out.
