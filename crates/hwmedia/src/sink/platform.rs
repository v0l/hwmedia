use super::{Bitstream, OutputKind, Reading, Sink, SinkReading};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    Android,
    Apple,
    Linux,
    Web,
    Windows,
}

impl Platform {
    pub const ALL: [Platform; 5] = [
        Platform::Android,
        Platform::Apple,
        Platform::Linux,
        Platform::Web,
        Platform::Windows,
    ];

    pub fn current() -> Option<Platform> {
        if cfg!(target_arch = "wasm32") {
            Some(Platform::Web)
        } else if cfg!(any(target_os = "macos", target_os = "ios")) {
            Some(Platform::Apple)
        } else if cfg!(target_os = "android") {
            Some(Platform::Android)
        } else if cfg!(target_os = "windows") {
            Some(Platform::Windows)
        } else if cfg!(target_os = "linux") {
            Some(Platform::Linux)
        } else {
            None
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Platform::Android => "android",
            Platform::Apple => "apple",
            Platform::Linux => "linux",
            Platform::Web => "web",
            Platform::Windows => "windows",
        }
    }
}

pub fn read() -> SinkReading {
    let reading = match Platform::current() {
        Some(platform) => read_on(platform),
        None => Reading::Unread(format!("no sink reader for {}", std::env::consts::OS)),
    };
    match &reading {
        Reading::Read(sink) => log::info!(
            "sink read: {} ({}) from {}",
            sink.name,
            sink.kind.label(),
            sink.source
        ),
        Reading::Unread(why) => log::warn!("sink not read: {why}"),
    }
    reading
}

pub fn read_on(platform: Platform) -> SinkReading {
    match platform {
        Platform::Web => browser_reading(),
        Platform::Linux => linux(),
        Platform::Android => super::android::best(android_all()),
        Platform::Apple => apple(),
        Platform::Windows => windows_default(),
    }
}

#[cfg(windows)]
fn windows_default() -> SinkReading {
    super::wasapi::read_default(&super::SystemWasapi)
}

#[cfg(not(windows))]
fn windows_default() -> SinkReading {
    windows_all().remove(0)
}

#[cfg(windows)]
fn windows_all() -> Vec<SinkReading> {
    super::wasapi::read_all(&super::SystemWasapi)
}

#[cfg(not(windows))]
fn windows_all() -> Vec<SinkReading> {
    vec![Reading::Unread(
        "the Windows sink reader runs only on a Windows build".into(),
    )]
}

pub fn read_all() -> Vec<SinkReading> {
    read_all_within(None)
}

pub fn read_all_within(pipewire_budget: Option<std::time::Duration>) -> Vec<SinkReading> {
    match Platform::current() {
        Some(Platform::Linux) => linux_all(pipewire_budget),
        Some(Platform::Android) => android_all(),
        Some(Platform::Windows) => windows_all(),
        _ => vec![read()],
    }
}

#[cfg(target_os = "android")]
fn android_all() -> Vec<SinkReading> {
    super::android::read_all(&*super::android::system())
}

#[cfg(not(target_os = "android"))]
fn android_all() -> Vec<SinkReading> {
    vec![Reading::Unread(
        "the Android sink reader runs only on an Android build".into(),
    )]
}

fn linux_all(pipewire_budget: Option<std::time::Duration>) -> Vec<SinkReading> {
    #[cfg(all(target_os = "linux", feature = "webos"))]
    if crate::webos::webos_release().is_some() {
        return vec![crate::webos::device::sink()];
    }
    super::linux::read_all_with(
        &super::linux::LinuxPaths {
            asound: std::path::Path::new(super::linux::ASOUND_DIR),
            drm: std::path::Path::new(super::linux::DRM_DIR),
        },
        pipewire_dump(pipewire_budget),
    )
}

#[cfg(all(target_os = "linux", feature = "pipewire"))]
fn pipewire_dump(budget: Option<std::time::Duration>) -> Option<Result<String, String>> {
    Some(super::pipewire::dump_system(budget))
}

#[cfg(not(all(target_os = "linux", feature = "pipewire")))]
fn pipewire_dump(_budget: Option<std::time::Duration>) -> Option<Result<String, String>> {
    None
}

fn linux() -> SinkReading {
    super::linux::best(linux_all(None))
}

#[cfg(target_os = "macos")]
fn apple() -> SinkReading {
    super::apple::read_default(&super::coreaudio::HalApi)
}

#[cfg(not(target_os = "macos"))]
fn apple() -> SinkReading {
    if cfg!(target_os = "ios") {
        Reading::Unread(
            "iOS and tvOS have no CoreAudio device list; AVAudioSession gives routes and channel counts and no list of encoded formats, so a bitstream route is not read"
                .into(),
        )
    } else {
        Reading::Unread("the Apple sink reader needs CoreAudio on macOS, iOS or tvOS".into())
    }
}

pub fn browser_reading() -> SinkReading {
    Reading::Read(Sink {
        name: "browser audio output".into(),
        kind: OutputKind::Browser,
        source: "Web Audio and WebCodecs".into(),
        profile: None,
        bitstream: Bitstream::Absent(
            "a browser plays decoded PCM through Web Audio and has no route for a compressed bitstream"
                .into(),
        ),
    })
}
