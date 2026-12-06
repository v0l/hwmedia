# Running the webOS check on a TV

Nothing in this crate has run on a TV. This page is the exact procedure for the person who owns one, to run when they decide to. The design and the list of what is unverified are in `docs/design.md` (D22).

## What the program does

`tv_check` probes the NDL library, prints the capability table, opens a presented H.264 decoder on a layer and a presented AAC decoder, feeds 10 seconds of test pattern and a sine tone, flushes, and writes every step with a millisecond stamp to a log file. Exit code 0 means NDL accepted everything and `Started` and `FirstFramePresented` arrived. Whether a picture is on screen and sound plays is for you to see and hear.

On a webOS 5 or later TV the program opens the AAC audio and the library offers Opus only, so the log will say the audio open failed and the run continues with video only. That is the expected result there.

## Samples

```sh
scripts/webos-samples.sh /tmp/hwmedia-samples
```

This writes `sample.h264` (1280x720, Main profile, Annex B, no B frames) and `sample.aac` (ADTS, 48 kHz stereo) using ffmpeg on the build machine only. Copy both to the TV folder named below.

## Build the ipk

You need the webosbrew native toolchain (`arm-webos-linux-gnueabi_sdk-buildroot`, run its `relocate-sdk.sh`) and `ares-package` (ares-cli-rs or the official `@webos-tools/cli`).

```sh
export WEBOS_SDK=$HOME/arm-webos-linux-gnueabi_sdk-buildroot
scripts/webos-ipk.sh
```

The ipk lands in `target/webos`. If your TV is not 32 bit ARM hard float, set `WEBOS_RUST_TARGET` and point the linker at a matching compiler.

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

Environment: `APPID` is the app id NDL wants, `HWMEDIA_WEBOS_WINDOW` is the exported window id (required on webOS 5 and later, an app has to create the exported window first, for example through SDL-webOS), `HWMEDIA_WEBOS_NDL` overrides the library path, `HWMEDIA_WEBOS_WIDTH` and `HWMEDIA_WEBOS_HEIGHT` describe the sample (default 1280 and 720).

Read the log:

```sh
scp root@<tv>:/media/developer/hwmedia/tv_check.log .
```

## What to report back

The whole log, which of picture and sound you saw and heard, the TV model, the webOS version, and `uname -m`. The first line with `probe ok` names the NDL ABI that was chosen. A `probe failed` or `open failed` line is a result too.
