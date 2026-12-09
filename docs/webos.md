# Running the webOS check on a TV

Nothing in this crate has decoded on a TV yet. A first set of runs on an LG C4 got as far as probing the library and failed when the process asked SDL for a window, see "LG TV 4 findings, UNVERIFIED" below. The design and the list of what is unverified are in `docs/design.md` (D22).

## What the program does

`tv_check` probes the NDL library, prints the capability table, opens a presented H.264 decoder on a layer and a presented Opus decoder, feeds up to 10 seconds of test pattern and a sine tone, flushes, and writes every step with a millisecond stamp to a log file. `HWMEDIA_TV_STEP` picks `window` (open the video and hold it 3 s), `video`, `audio` or `both` (default), and `HWMEDIA_TV_SECONDS` limits the sample length. Exit code 0 means NDL accepted everything and `Started` and `FirstFramePresented` arrived. Whether a picture is on screen and sound plays is for you to see and hear.

On a webOS 5 or later TV the library offers Opus only, so the audio sample is Opus. AAC is not named anywhere in the C4 impl library.

## Samples

```sh
scripts/webos-samples.sh /tmp/hwmedia-samples
```

This writes `sample.h264` (1280x720, Main profile, Annex B, no B frames) and `sample.opus` (Ogg Opus, 48 kHz stereo, 20 ms frames, 440 Hz sine) using ffmpeg on the build machine only. Copy both to the TV folder named below.

## Build for the C4 (webOS 11, 32 bit soft float ARM)

The C4 kernel is aarch64 but its whole userland is 32 bit ARM with the soft float ABI (interpreter `/lib/ld-linux.so.3`, glibc 2.39). The Rust target is `armv7-unknown-linux-gnueabi`, not the hard float one.

```sh
sudo apt install gcc-arm-linux-gnueabi libc6-dev-armel-cross
rustup target add armv7-unknown-linux-gnueabi
CARGO_TARGET_ARMV7_UNKNOWN_LINUX_GNUEABI_LINKER=arm-linux-gnueabi-gcc \
  cargo build --release --target armv7-unknown-linux-gnueabi -p hwmedia --example webos_tv_check
arm-linux-gnueabi-strip target/armv7-unknown-linux-gnueabi/release/examples/tv_check
```

The result is a 462 KB PIE that needs only libgcc_s, libc and ld-linux. `scripts/webos-run-on-tv.sh` does the build, serves the three files over a short lived local http server, runs the binary on a TV with a root telnet or ssh shell and cleans up.

## LG TV 4 findings, UNVERIFIED

VERIFIED on webOS 11.2: the probe and the capability table. UNVERIFIED: the window, H.264 and Opus. Nothing was seen or heard on the TV.

Test on 6 Dec, OLED65C44LA, webOS 11.2.0, 7 runs of the binary through the telnet root shell, files pulled with wget into `/tmp/hwmedia`. Nothing was seen or heard on the TV: no picture and no sound has been confirmed. Window creation, H.264 and Opus playback are UNVERIFIED.

What worked on the TV:

```
probe ok: library libNDL_directmedia.so.1 abi V2 release Some("11.2.0") multichannel callback true
Video Decode h264 Hardware 3840x2160 present   (hevc, vp9, av1 the same)
Audio Decode opus Hardware present
```

What failed, in order:

| Run | Change | Result |
| --- | --- | --- |
| 1 | no window id, no SDL | `video open failed: NDL DirectMedia v2 needs the exported window id`; NDL itself then logged `fail creating exported window : no video device` |
| 2 | SDL_Init(VIDEO) from the backend, then exported window | SDL video started on wayland-0 and the TV logged `exportedwindow create fail : no SDL windows` |
| 3 to 6 | hidden SDL_CreateWindow first, empty or set `APPID` | segfault inside SDL `Wayland_CreateWindow` at `wl_webos_shell_get_shell_surface` (with `APPID` set SDL also registers itself through luna) |
| 7 | audio only, no window code | segfault before the first log line after the sample load, so NDL's own init also needs an app identity |

The run 2 variant without `APPID` stopped earlier with `NDL_DirectMediaInit failed` because NDL needs a non empty app id.

Cause, from reading the TV (read only): real native apps are started by `sam` (the application manager) with a JSON launch payload (`event launch`, `appId`, `@system_native_app`) and run with `XDG_RUNTIME_DIR=/tmp/xdg`, `SDL_VIDEODRIVER=wayland`, `QT_WAYLAND_SHELL_INTEGRATION=webos` and the app registered under its appId. A process started from the telnet shell has none of that, so `wl_webos_shell_get_shell_surface` has no app to bind. The backend now detects this: before it calls SDL it forks a probe child, and a crash in the child becomes an `Unsupported` error that names the socket and the missing registration, never a crashed process.

Options from here: install the binary as a developer app (needs Developer Mode reopened on the TV by its owner) or use a different video path. Both are for the TV owner to decide.

Log excerpts of the failing runs (full text in the evidence folder of the test machine):

```
run 1  video open failed: Unsupported: NDL DirectMedia v2 needs the exported window id in the layer target
       [SDL2:ERROR:0] fail creating exported window : no video device
run 2  WEBOS_[DEBUG:ERROR] exportedwindow create fail : no SDL windows
       video open failed: Os refused: Platform(-1): NDL_DirectMediaInit failed:
run 3  Segmentation fault (core dumped)   after "exported window id None"
run 4  last SDL line: [Wayland_CreateWindow] call wl_webos_shell_get_shell_surf  then Segmentation fault
run 5  Segmentation fault (core dumped)
run 6  EXIT=139, same last SDL line as run 4
run 7  step audio: Segmentation fault (core dumped) after "exported window id None"
```

### Next step once a developer app route exists

The user reopens Developer Mode on the TV. Then on the build machine:

```sh
scripts/webos-ipk.sh
ares-setup-device --add tv4 --info "{'host':'10.100.6.13','port':'9922','username':'prisoner','privatekey':'lgtv4_webos_rsa'}"
ares-install -d tv4 target/webos/org.hwmedia.tvcheck_0.1.0_all.ipk
ssh -p 9922 prisoner@10.100.6.13 'mkdir -p /media/developer/hwmedia'
scp -P 9922 /tmp/hwmedia-samples/sample.h264 /tmp/hwmedia-samples/sample.opus prisoner@10.100.6.13:/media/developer/hwmedia/
ares-launch -d tv4 org.hwmedia.tvcheck
```

Run as the installed app, so the application manager gives the process its app id and shell registration. Run the steps in order (`window`, `video`, `audio`, `both`), read `/media/developer/hwmedia/tv_check.log` after each, and look at the screen and listen for the 440 Hz tone. The `run.sh` the script writes does not set `HWMEDIA_TV_STEP` yet, so edit it or export the variable in it for the step you want.

Verified and not verified on this TV:

| Item | State |
| --- | --- |
| NDL library load, V2 ABI detection, release string | verified |
| capability table from a real library | verified (static table, not measured per codec) |
| creating the exported window from a telnet shell | fails, see above |
| H.264, Opus, flush, picture, sound, A/V sync | UNVERIFIED |
| HEVC, VP9, AV1, 4K, HDR, AAC, V1 ABI, webOS below 11, playerAPIs | UNVERIFIED |

## LG TV 4 V4L2 decoder path

A separate route that needs no app identity: the kernel's own stateful V4L2 decoder. Run 8 (read only, open, `VIDIOC_QUERYCAP`, `VIDIOC_ENUM_FMT`) on `/dev/video21`:

```
driver vdec-decoder card LG SoC Video Decoder bus platform:lgsoc-vdec-decoder caps 0x84204000
capture_mplane: NM12, NV12, LFBC (LG private frame buffer compression)
output_mplane: H264 H263 MPG1 MPG2 MPG4 VP80 VP90 HEVC AV01 VVC1 FLV1
```

These are the plain compressed formats, not the `_SLICE` ones, so it is the stateful model and needs no `/dev/media*` node. The `hwmedia::v4l2` module drives it through the hwmedia `Backend` API (`open_video_decoder`, NV12 CPU frames, submit and poll, flush through `VIDIOC_DECODER_CMD`) and `crates/hwmedia/src/v4l2/examples/v4l2_decode.rs` decodes an Annex B H.264 file to raw NV12.

Run 9 and 10 (640x360 H.264, 60 access units, `/dev/video21`, no window, nothing on screen):

```
probe ok: device /dev/video21
Video Decode h264 Hardware 4096x4096 1 frames   (vp8, vp9, hevc, av1 the same)
sample: 60 access units
decoder open ok
```

Run 9 stopped at `height 360 is above the largest supported 16`, a bug in reading the stepwise frame size range, fixed with a regression test. Run 10 opened the decoder (S_FMT on both queues, REQBUFS, event subscription, STREAMON on the output queue) and the telnet session dropped while feeding the first access unit. The TV stayed up (uptime 15412 s afterwards, ping fine), no process of the test was left and the output file was empty. No frame was decoded.

Run 11 (same sample, a trace build, `HWMEDIA_V4L2_TRACE=1` prints every ioctl): the decoder never raised `SOURCE_CHANGE` before it got data, the capture queue stayed unconfigured and `VIDIOC_DQBUF (capture)` spun, 5720 polls in 12 s with 0 frames. The kernel log showed a clean release, the TV stayed up. Run 12 set up the capture queue (G_FMT, S_FMT NV12, REQBUFS, QBUF, STREAMON) right after the output queue:

```
decoder open ok
format changed Video { width: 640, height: 360 ... }
first frame 640x360 after 12 ms
submitted all units
flush requested FlushId(1)
flushed FlushId(1)
summary: frames 60 bytes 20736000 pts_ascending true total 158 ms
```

Ran on the TV, 60 frames of NV12 out in 158 ms, no picture or sound involved. Compared with `ffmpeg -pix_fmt nv12` on this desktop: all 60 luma planes are bit exact, the chroma planes differ (PSNR u 18 dB, v 15 dB), so the chroma copy or the TV's chroma layout is not right yet. Run 13 added the EPIPE handling (`VIDIOC_DQBUF (capture)` returns EPIPE after the last frame, now read as the end of the stream) and ended `exit 0`, `frames 60 clean true flushed true total 206 ms`. The capture format the TV picked is NV12 in one plane, 640 bytes per line, 353280 bytes (368 padded rows). A frame decoded from the output shows the right test pattern with wrong chroma blocks.

Run 14 read the chroma plane at 360 padded rows instead of 368: chroma rows 8 to 179 then matched ffmpeg exactly (no differences above 6 levels) and only the first 8 chroma rows were wrong (a constant 210). So the chroma data is sound and the start offset or a top crop is what is off by 8 luma rows; the 368 row guess in `decoder.rs` is wrong Run 15 found the cause. The single plane NV12 the TV offers is not a plain NV12 layout: the first 8 chroma rows after row 368 hold other data and the real chroma starts 8 rows later (rows 8 to 179 of the picture sat at lines 368 to 539, shifted by the 8 missing rows). Neither the crop top (0) nor the selection explains it, so neither reading was confirmed. The TV's two plane format NM12 (luma 235520 bytes, chroma 117760 bytes, 640 bytes per line) is plain: luma plane then a chroma plane, and 60 of 60 frames matched `ffmpeg -pix_fmt nv12` byte for byte. The decoder now asks for NM12 first and falls back to NV12. Ran on the TV: 60 frames in 157 ms, output identical to the ffmpeg reference (cmp), nothing left on the TV.

Backend choice on webOS: the NDL backend is only for a process that runs as a registered webOS app (installed with `appInstallService/dev/install`, launched by the application manager); outside an app, use the V4L2 backend. Inside an app the exported window and SDL init work, and `NDL_DirectMediaLoad` still segfaults, which is the open NDL item.

 and keeps the old source change path as the fallback. Three TV runs on this path, all under `timeout`, nothing left on the TV (`/tmp/hwmedia` removed, no process left). Status: V4L2 H.264 decode on TV 4 produces frames bit exact in luma and chroma (run 15).

## Build the ipk

You need the webosbrew native toolchain (`arm-webos-linux-gnueabi_sdk-buildroot`, run its `relocate-sdk.sh`) and `ares-package` (ares-cli-rs or the official `@webos-tools/cli`).

```sh
export WEBOS_SDK=$HOME/arm-webos-linux-gnueabi_sdk-buildroot
scripts/webos-ipk.sh
```

The ipk lands in `target/webos`. The default target is `armv7-unknown-linux-gnueabi`. Without `WEBOS_SDK` the script links with the Debian cross compiler `arm-linux-gnueabi-gcc`. Set `WEBOS_RUST_TARGET` for another TV.

## Install and run on a rooted TV

```sh
ares-install -d <tv> target/webos/org.hwmedia.tvcheck_0.1.0_all.ipk
ssh root@<tv> 'mkdir -p /media/developer/hwmedia'
scp /tmp/hwmedia-samples/sample.* root@<tv>:/media/developer/hwmedia/
ares-launch -d <tv> org.hwmedia.tvcheck
```

Or run the binary from a shell with the environment the program reads:

```sh
APPID=org.hwmedia.tvcheck HWMEDIA_WEBOS_WINDOW=<exported window id> \
  /media/developer/org.hwmedia.tvcheck/tv_check /media/developer/hwmedia /media/developer/hwmedia/tv_check.log
```

Environment: `APPID` is the app id the TV's SDL registers (leave it unset when not run as an app, it changes the SDL window path), `HWMEDIA_WEBOS_APPID` is the app id given to NDL only, `HWMEDIA_WEBOS_WINDOW` is an exported window id the application made itself (without it the backend creates and owns one through the TV's SDL, loaded at run time), `HWMEDIA_WEBOS_SDL` overrides the SDL library path, `HWMEDIA_WEBOS_NDL` overrides the NDL library path, `HWMEDIA_WEBOS_WIDTH` and `HWMEDIA_WEBOS_HEIGHT` describe the sample (default 1280 and 720).

Read the log:

```sh
scp root@<tv>:/media/developer/hwmedia/tv_check.log .
```

## What to report back

The whole log, which of picture and sound you saw and heard, the TV model, the webOS version, and `uname -m`. The first line with `probe ok` names the NDL ABI that was chosen. A `probe failed` or `open failed` line is a result too.
