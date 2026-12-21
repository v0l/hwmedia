use super::{EldFormat, OutputKind, Reading};

pub(super) const USAGE_MEDIA: i32 = 1;
pub(super) const CONTENT_TYPE_MOVIE: i32 = 3;
pub(super) const GET_DEVICES_OUTPUTS: i32 = 2;

pub(super) const CHANNEL_OUT_STEREO: i32 = 12;
pub(super) const CHANNEL_OUT_5POINT1: i32 = 252;
pub(super) const CHANNEL_OUT_7POINT1_SURROUND: i32 = 6396;
pub(super) const PROBE_CHANNEL_MASKS: [i32; 3] = [
    CHANNEL_OUT_STEREO,
    CHANNEL_OUT_5POINT1,
    CHANNEL_OUT_7POINT1_SURROUND,
];

pub(super) const ENCAPSULATION_PCM: i32 = 2;
pub(super) const ENCAPSULATION_NONE: i32 = 0;
pub(super) const ENCODING_PCM_16BIT: i32 = 2;

pub(super) const ENCODING_AC3: i32 = 5;
pub(super) const ENCODING_E_AC3: i32 = 6;
pub(super) const ENCODING_DTS: i32 = 7;
pub(super) const ENCODING_DTS_HD: i32 = 8;
pub(super) const ENCODING_DOLBY_TRUEHD: i32 = 14;
pub(super) const ENCODING_DOLBY_MAT: i32 = 19;
pub(super) const ENCODING_E_AC3_JOC: i32 = 18;
pub(super) const ENCODING_DTS_HD_MA: i32 = 29;
pub(super) const ENCODING_IEC61937: i32 = 13;

pub(super) const TYPE_BUILTIN_SPEAKER: i32 = 2;
pub(super) const TYPE_BLUETOOTH_A2DP: i32 = 8;
pub(super) const TYPE_HDMI: i32 = 9;
pub(super) const TYPE_HDMI_ARC: i32 = 10;
pub(super) const TYPE_LINE_DIGITAL: i32 = 6;
pub(super) const TYPE_USB_ACCESSORY: i32 = 12;
pub(super) const TYPE_USB_DEVICE: i32 = 11;
pub(super) const TYPE_USB_HEADSET: i32 = 22;
pub(super) const TYPE_BLE_HEADSET: i32 = 26;
pub(super) const TYPE_BLE_SPEAKER: i32 = 27;
pub(super) const TYPE_BUILTIN_SPEAKER_SAFE: i32 = 24;
pub(super) const TYPE_HDMI_EARC: i32 = 29;

pub(super) const SDK_CONSTANTS: [(&str, &str, i32); 30] = [
    ("AudioFormat", "ENCODING_PCM_16BIT", ENCODING_PCM_16BIT),
    (
        "AudioProfile",
        "AUDIO_ENCAPSULATION_TYPE_NONE",
        ENCAPSULATION_NONE,
    ),
    ("AudioAttributes", "USAGE_MEDIA", USAGE_MEDIA),
    ("AudioAttributes", "CONTENT_TYPE_MOVIE", CONTENT_TYPE_MOVIE),
    ("AudioManager", "GET_DEVICES_OUTPUTS", GET_DEVICES_OUTPUTS),
    ("AudioFormat", "CHANNEL_OUT_STEREO", CHANNEL_OUT_STEREO),
    ("AudioFormat", "CHANNEL_OUT_5POINT1", CHANNEL_OUT_5POINT1),
    (
        "AudioFormat",
        "CHANNEL_OUT_7POINT1_SURROUND",
        CHANNEL_OUT_7POINT1_SURROUND,
    ),
    (
        "AudioProfile",
        "AUDIO_ENCAPSULATION_TYPE_PCM",
        ENCAPSULATION_PCM,
    ),
    ("AudioFormat", "ENCODING_AC3", ENCODING_AC3),
    ("AudioFormat", "ENCODING_E_AC3", ENCODING_E_AC3),
    ("AudioFormat", "ENCODING_DTS", ENCODING_DTS),
    ("AudioFormat", "ENCODING_DTS_HD", ENCODING_DTS_HD),
    (
        "AudioFormat",
        "ENCODING_DOLBY_TRUEHD",
        ENCODING_DOLBY_TRUEHD,
    ),
    ("AudioFormat", "ENCODING_DOLBY_MAT", ENCODING_DOLBY_MAT),
    ("AudioFormat", "ENCODING_E_AC3_JOC", ENCODING_E_AC3_JOC),
    ("AudioFormat", "ENCODING_DTS_HD_MA", ENCODING_DTS_HD_MA),
    ("AudioFormat", "ENCODING_IEC61937", ENCODING_IEC61937),
    (
        "AudioDeviceInfo",
        "TYPE_BUILTIN_SPEAKER",
        TYPE_BUILTIN_SPEAKER,
    ),
    (
        "AudioDeviceInfo",
        "TYPE_BLUETOOTH_A2DP",
        TYPE_BLUETOOTH_A2DP,
    ),
    ("AudioDeviceInfo", "TYPE_HDMI", TYPE_HDMI),
    ("AudioDeviceInfo", "TYPE_HDMI_ARC", TYPE_HDMI_ARC),
    ("AudioDeviceInfo", "TYPE_LINE_DIGITAL", TYPE_LINE_DIGITAL),
    ("AudioDeviceInfo", "TYPE_USB_ACCESSORY", TYPE_USB_ACCESSORY),
    ("AudioDeviceInfo", "TYPE_USB_DEVICE", TYPE_USB_DEVICE),
    ("AudioDeviceInfo", "TYPE_USB_HEADSET", TYPE_USB_HEADSET),
    ("AudioDeviceInfo", "TYPE_BLE_HEADSET", TYPE_BLE_HEADSET),
    ("AudioDeviceInfo", "TYPE_BLE_SPEAKER", TYPE_BLE_SPEAKER),
    (
        "AudioDeviceInfo",
        "TYPE_BUILTIN_SPEAKER_SAFE",
        TYPE_BUILTIN_SPEAKER_SAFE,
    ),
    ("AudioDeviceInfo", "TYPE_HDMI_EARC", TYPE_HDMI_EARC),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ObjectAudio {
    Yes,
    No,
    NotListed(&'static str),
}

impl ObjectAudio {
    pub(super) fn reading(self) -> Reading<bool> {
        match self {
            ObjectAudio::Yes => Reading::Read(true),
            ObjectAudio::No => Reading::Read(false),
            ObjectAudio::NotListed(why) => Reading::Unread(why.into()),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Encoding {
    pub(super) code: i32,
    pub(super) format: EldFormat,
    pub(super) object_audio: ObjectAudio,
}

const ATMOS_NOT_FLAGGED: &str = "Android has no encoding that says this stream carries objects";

pub(super) const ENCODINGS: [Encoding; 8] = [
    Encoding {
        code: ENCODING_AC3,
        format: EldFormat::Ac3,
        object_audio: ObjectAudio::No,
    },
    Encoding {
        code: ENCODING_E_AC3,
        format: EldFormat::Eac3,
        object_audio: ObjectAudio::No,
    },
    Encoding {
        code: ENCODING_E_AC3_JOC,
        format: EldFormat::Eac3,
        object_audio: ObjectAudio::Yes,
    },
    Encoding {
        code: ENCODING_DTS,
        format: EldFormat::Dts,
        object_audio: ObjectAudio::No,
    },
    Encoding {
        code: ENCODING_DTS_HD,
        format: EldFormat::DtsHd,
        object_audio: ObjectAudio::NotListed(ATMOS_NOT_FLAGGED),
    },
    Encoding {
        code: ENCODING_DOLBY_TRUEHD,
        format: EldFormat::TrueHd,
        object_audio: ObjectAudio::NotListed(ATMOS_NOT_FLAGGED),
    },
    Encoding {
        code: ENCODING_DTS_HD_MA,
        format: EldFormat::DtsHd,
        object_audio: ObjectAudio::NotListed(ATMOS_NOT_FLAGGED),
    },
    Encoding {
        code: ENCODING_DOLBY_MAT,
        format: EldFormat::TrueHd,
        object_audio: ObjectAudio::NotListed(ATMOS_NOT_FLAGGED),
    },
];

pub(super) fn encoding_name(code: i32) -> String {
    SDK_CONSTANTS
        .iter()
        .find(|(class, name, value)| {
            *class == "AudioFormat" && name.starts_with("ENCODING_") && *value == code
        })
        .map_or_else(
            || format!("encoding {code}"),
            |(_, name, _)| name.to_string(),
        )
}

pub(super) fn encoding(code: i32) -> Option<Encoding> {
    ENCODINGS.iter().find(|e| e.code == code).copied()
}

pub(super) fn output_rank(device_type: i32) -> u8 {
    match device_type {
        TYPE_HDMI_EARC => 0,
        TYPE_HDMI_ARC => 1,
        TYPE_HDMI => 2,
        TYPE_USB_DEVICE | TYPE_USB_HEADSET | TYPE_USB_ACCESSORY => 3,
        TYPE_LINE_DIGITAL => 4,
        TYPE_BLUETOOTH_A2DP | TYPE_BLE_HEADSET | TYPE_BLE_SPEAKER => 5,
        TYPE_BUILTIN_SPEAKER | TYPE_BUILTIN_SPEAKER_SAFE => 6,
        _ => 7,
    }
}

pub(super) fn output_kind(device_type: i32) -> OutputKind {
    match device_type {
        TYPE_HDMI | TYPE_HDMI_ARC | TYPE_HDMI_EARC => OutputKind::Hdmi,
        TYPE_LINE_DIGITAL => OutputKind::Spdif,
        TYPE_BLUETOOTH_A2DP | TYPE_BLE_HEADSET | TYPE_BLE_SPEAKER => OutputKind::Bluetooth,
        TYPE_BUILTIN_SPEAKER | TYPE_BUILTIN_SPEAKER_SAFE => OutputKind::Speakers,
        TYPE_USB_DEVICE | TYPE_USB_HEADSET | TYPE_USB_ACCESSORY => OutputKind::Usb,
        other => OutputKind::Other(format!("android device type {other}")),
    }
}

pub(super) fn type_name(device_type: i32) -> String {
    match device_type {
        TYPE_HDMI_EARC => "TYPE_HDMI_EARC".into(),
        TYPE_HDMI_ARC => "TYPE_HDMI_ARC".into(),
        TYPE_HDMI => "TYPE_HDMI".into(),
        TYPE_USB_DEVICE => "TYPE_USB_DEVICE".into(),
        TYPE_USB_HEADSET => "TYPE_USB_HEADSET".into(),
        TYPE_USB_ACCESSORY => "TYPE_USB_ACCESSORY".into(),
        TYPE_LINE_DIGITAL => "TYPE_LINE_DIGITAL".into(),
        TYPE_BLUETOOTH_A2DP => "TYPE_BLUETOOTH_A2DP".into(),
        TYPE_BLE_HEADSET => "TYPE_BLE_HEADSET".into(),
        TYPE_BLE_SPEAKER => "TYPE_BLE_SPEAKER".into(),
        TYPE_BUILTIN_SPEAKER => "TYPE_BUILTIN_SPEAKER".into(),
        TYPE_BUILTIN_SPEAKER_SAFE => "TYPE_BUILTIN_SPEAKER_SAFE".into(),
        other => format!("type {other}"),
    }
}
