# Running the webOS check on a TV

`webos_tv_check` probes the webOS library, prints the capability table, opens a presented H.264 decoder on a layer and a presented Opus decoder, feeds up to 10 seconds of test pattern and a sine tone, flushes, and writes every step with a millisecond stamp to a log file. Nothing in it can tell whether a picture is on screen or sound plays: that is for you to see and hear.

`HWMEDIA_TV_STEP` picks `window` (open the video and hold it 3 s), `video`, `audio` or `both` (default). `HWMEDIA_TV_SECONDS` limits the sample length. Exit code 0 means the platform accepted everything and `Started` and `FirstFramePresented` arrived.

## Samples

```sh
scripts/webos-samples.sh /tmp/hwmedia-samples
```

This writes `sample.h264` (1280x720, Main profile, Annex B, no B frames) and `sample.opus` (Ogg Opus, 48 kHz stereo, 20 ms frames, 440 Hz sine) with ffmpeg on the build machine only. Copy both to the folder on the TV named below.

## Build for a TV with a 32 bit soft float ARM userland

The Rust target is `armv7-unknown-linux-gnueabi`.

```sh
sudo apt install gcc-arm-linux-gnueabi libc6-dev-armel-cross
rustup target add armv7-unknown-linux-gnueabi
CARGO_TARGET_ARMV7_UNKNOWN_LINUX_GNUEABI_LINKER=arm-linux-gnueabi-gcc \
  cargo build --release --target armv7-unknown-linux-gnueabi -p hwmedia --example webos_tv_check
```

## Build the ipk

You need the webosbrew native toolchain (`arm-webos-linux-gnueabi_sdk-buildroot`, run its `relocate-sdk.sh`) and `ares-package`.

```sh
export WEBOS_SDK=$HOME/arm-webos-linux-gnueabi_sdk-buildroot
scripts/webos-ipk.sh
```

The ipk lands in `target/webos`. The default target is `armv7-unknown-linux-gnueabi`. Without `WEBOS_SDK` the script links with `arm-linux-gnueabi-gcc`. Set `WEBOS_RUST_TARGET` for another TV.

## Install and run

Run it as an installed app, so the application manager gives the process its app id and shell registration. The TV's SDL crashes in a process that is not a registered app, and the backend turns that into an `Unsupported` error.

```sh
ares-install -d <tv> target/webos/org.hwmedia.tvcheck_0.1.0_all.ipk
ssh root@<tv> 'mkdir -p /media/developer/hwmedia'
scp /tmp/hwmedia-samples/sample.* root@<tv>:/media/developer/hwmedia/
ares-launch -d <tv> org.hwmedia.tvcheck
```

The `run.sh` the script writes does not set `HWMEDIA_TV_STEP`, so edit it or export the variable in it for the step you want. Or run the binary from a shell with the environment the program reads:

```sh
APPID=org.hwmedia.tvcheck HWMEDIA_WEBOS_WINDOW=<exported window id> \
  /media/developer/org.hwmedia.tvcheck/tv_check /media/developer/hwmedia /media/developer/hwmedia/tv_check.log
```

Environment: `APPID` is the app id the TV's SDL registers (leave it unset when not run as an app), `HWMEDIA_WEBOS_APPID` is the app id given to the platform library only, `HWMEDIA_WEBOS_WINDOW` is an exported window id the application made itself (without it the backend creates and owns one through the TV's SDL, loaded at run time), `HWMEDIA_WEBOS_SDL` overrides the SDL library path, `HWMEDIA_WEBOS_NDL` overrides the NDL library path, `HWMEDIA_WEBOS_PIPELINE=ndl` skips the Starfish route and uses NDL, `HWMEDIA_WEBOS_WIDTH` and `HWMEDIA_WEBOS_HEIGHT` describe the sample (default 1280 and 720).

Read the log:

```sh
scp root@<tv>:/media/developer/hwmedia/tv_check.log .
```

## What to report back

The whole log, which of picture and sound you saw and heard, the TV model, the webOS version, and `uname -m`. A `probe failed` or `open failed` line is a result too.

## Without an app

The V4L2 backend needs no app identity. `cargo run --example v4l2_decode` decodes an Annex B H.264 file to raw NV12 on a TV that exposes a stateful decoder node, and `cargo run --example v4l2_probe` lists what the node offers.
