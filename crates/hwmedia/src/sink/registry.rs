#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    Produced,
    Refused(&'static str),
}

pub const OUTPUT_KINDS: [(&str, &str, Route); 42] = [
    ("windows", "Speakers", Route::Produced),
    ("windows", "Hdmi", Route::Produced),
    ("windows", "Spdif", Route::Produced),
    ("windows", "Usb", Route::Produced),
    ("windows", "Bluetooth", Route::Produced),
    ("windows", "Other", Route::Produced),
    (
        "windows",
        "Browser",
        Route::Refused("a browser is not a WASAPI render endpoint"),
    ),
    ("linux", "Speakers", Route::Produced),
    ("linux", "Hdmi", Route::Produced),
    ("linux", "Spdif", Route::Produced),
    ("linux", "Usb", Route::Produced),
    (
        "linux",
        "Bluetooth",
        Route::Refused(
            "ALSA cards do not carry Bluetooth, bluez sinks exist only in PipeWire and PulseAudio",
        ),
    ),
    (
        "linux",
        "Browser",
        Route::Refused("a browser has no /proc/asound"),
    ),
    (
        "linux",
        "Other",
        Route::Refused(
            "an ALSA card the reader cannot classify is an Unread with its name, never a named kind",
        ),
    ),
    ("apple", "Speakers", Route::Produced),
    ("apple", "Hdmi", Route::Produced),
    ("apple", "Bluetooth", Route::Produced),
    ("apple", "Other", Route::Produced),
    (
        "apple",
        "Spdif",
        Route::Refused("the CoreAudio transport table has no S/PDIF entry"),
    ),
    (
        "apple",
        "Usb",
        Route::Refused("CoreAudio usb transport maps to Other(usb) with its own label"),
    ),
    (
        "apple",
        "Browser",
        Route::Refused("a browser is not CoreAudio"),
    ),
    ("web", "Browser", Route::Produced),
    (
        "web",
        "Speakers",
        Route::Refused("the browser does not say what is behind its output"),
    ),
    (
        "web",
        "Hdmi",
        Route::Refused("the browser does not say what is behind its output"),
    ),
    (
        "web",
        "Spdif",
        Route::Refused("the browser does not say what is behind its output"),
    ),
    (
        "web",
        "Usb",
        Route::Refused("the browser does not say what is behind its output"),
    ),
    (
        "web",
        "Bluetooth",
        Route::Refused("the browser does not say what is behind its output"),
    ),
    (
        "web",
        "Other",
        Route::Refused("the browser does not say what is behind its output"),
    ),
    ("webos", "Speakers", Route::Produced),
    ("webos", "Bluetooth", Route::Produced),
    ("webos", "Spdif", Route::Produced),
    ("webos", "Hdmi", Route::Produced),
    (
        "webos",
        "Usb",
        Route::Refused("webOS getSoundOutput has no USB output"),
    ),
    (
        "webos",
        "Browser",
        Route::Refused("webOS is not a browser sink"),
    ),
    (
        "webos",
        "Other",
        Route::Refused("an unknown webOS sound output is an Unread with its name"),
    ),
    ("android", "Speakers", Route::Produced),
    ("android", "Hdmi", Route::Produced),
    ("android", "Spdif", Route::Produced),
    ("android", "Usb", Route::Produced),
    ("android", "Bluetooth", Route::Produced),
    ("android", "Other", Route::Produced),
    (
        "android",
        "Browser",
        Route::Refused(
            "AudioDeviceInfo has no browser type, a WebView plays through the device outputs",
        ),
    ),
];
