use std::fmt::Write as _;

pub mod android;
#[cfg(target_os = "android")]
mod android_jni;
pub mod android_recorded;
mod android_table;
mod apple;
#[cfg(target_os = "macos")]
mod coreaudio;
mod eld;
mod linux;
#[cfg(feature = "pipewire")]
mod pipewire;
mod platform;
mod registry;
mod wasapi;
#[cfg(windows)]
mod wasapi_system;

pub use apple::{
    CoreAudioApi, PhysicalFormat, RecordedApi, read_all as coreaudio_read_all,
    read_default as coreaudio_read_default, record as coreaudio_record,
};
#[cfg(target_os = "macos")]
pub use coreaudio::HalApi;
pub use eld::{DescriptorDetail, Eld, EldFormat, EldLayout, EldSad};
pub use linux::{
    ASOUND_DIR, DRM_DIR, LinuxPaths, read_all as read_asound, read_all_with as read_asound_with,
};
#[cfg(feature = "pipewire")]
pub use pipewire::dump_system as pipewire_dump;
pub use platform::{Platform, browser_reading, read, read_all, read_all_within, read_on};
pub use registry::{OUTPUT_KINDS, Route};
pub use wasapi::{
    Hresult, Probe, RecordedWasapi, WasapiApi, read_all as wasapi_read_all, record as wasapi_record,
};
#[cfg(windows)]
pub use wasapi_system::SystemWasapi;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reading<T> {
    Read(T),
    Unread(String),
}

impl<T> Reading<T> {
    pub fn read(&self) -> Option<&T> {
        match self {
            Reading::Read(v) => Some(v),
            Reading::Unread(_) => None,
        }
    }

    pub fn unread_reason(&self) -> Option<&str> {
        match self {
            Reading::Read(_) => None,
            Reading::Unread(why) => Some(why),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OutputKind {
    Speakers,
    Hdmi,
    Spdif,
    Usb,
    Bluetooth,
    Browser,
    Other(String),
}

impl OutputKind {
    pub fn label(&self) -> &str {
        match self {
            OutputKind::Speakers => "speakers",
            OutputKind::Hdmi => "hdmi",
            OutputKind::Spdif => "spdif",
            OutputKind::Usb => "usb",
            OutputKind::Bluetooth => "bluetooth",
            OutputKind::Browser => "browser",
            OutputKind::Other(name) => name,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SinkEntry {
    pub format: EldFormat,
    pub max_channels: u16,
    pub sample_rates: Vec<u32>,
    pub object_audio: Reading<bool>,
    pub native: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Bitstream {
    Absent(String),
    Unread(String),
    Listed(Vec<SinkEntry>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sink {
    pub name: String,
    pub kind: OutputKind,
    pub source: String,
    pub profile: Option<SinkProfile>,
    pub bitstream: Bitstream,
}

pub type SinkReading = Reading<Sink>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Availability {
    Yes,
    No,
    Unknown,
}

impl Availability {
    pub fn parse(text: &str) -> Availability {
        match text {
            "yes" => Availability::Yes,
            "no" => Availability::No,
            _ => Availability::Unknown,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Availability::Yes => "yes",
            Availability::No => "no",
            Availability::Unknown => "unknown",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProfileRoute {
    Off,
    Hdmi,
    Spdif,
    Analog,
    Headset,
    Bluetooth,
    ProAudio,
    Other(String),
}

impl ProfileRoute {
    pub fn label(&self) -> &str {
        match self {
            ProfileRoute::Off => "off",
            ProfileRoute::Hdmi => "hdmi",
            ProfileRoute::Spdif => "spdif",
            ProfileRoute::Analog => "analog",
            ProfileRoute::Headset => "headset",
            ProfileRoute::Bluetooth => "a2dp",
            ProfileRoute::ProAudio => "pro-audio",
            ProfileRoute::Other(name) => name,
        }
    }

    pub fn digital(&self) -> bool {
        matches!(self, ProfileRoute::Hdmi | ProfileRoute::Spdif)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortReading {
    pub name: String,
    pub description: String,
    pub availability: Availability,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SinkProfile {
    pub card: String,
    pub name: String,
    pub description: String,
    pub route: ProfileRoute,
    pub ports: Vec<PortReading>,
    pub codec: Option<String>,
}

impl SinkProfile {
    pub fn blocks_passthrough(&self) -> Option<String> {
        let named = format!("profile {} ({})", self.name, self.description);
        match &self.route {
            ProfileRoute::Off => Some(format!(
                "{named} of {} disables every route, so no bitstream can reach the sink",
                self.card
            )),
            _ => None,
        }
    }

    pub fn blocks_digital_sink(&self) -> Option<String> {
        if let Some(why) = self.blocks_passthrough() {
            return Some(why);
        }
        if self.route.digital() {
            return None;
        }
        Some(format!(
            "profile {} ({}) of {} carries the {} route, not a digital or HDMI one",
            self.name,
            self.description,
            self.card,
            self.route.label()
        ))
    }
}

impl Sink {
    pub fn entries(&self) -> &[SinkEntry] {
        match &self.bitstream {
            Bitstream::Listed(entries) => entries,
            _ => &[],
        }
    }

    pub fn entry(&self, format: EldFormat) -> Option<&SinkEntry> {
        self.entries().iter().find(|e| e.format == format)
    }

    pub fn from_eld(kind: OutputKind, name: &str, source: &str, eld: &Eld) -> SinkReading {
        if !eld.connected {
            return Reading::Unread(format!("{source} reports no connected sink"));
        }
        let mut entries: Vec<SinkEntry> = Vec::new();
        for sad in eld.descriptors() {
            let object_audio = object_audio_of(&sad, eld.detail);
            match entries.iter_mut().find(|e| e.format == sad.format) {
                Some(entry) => entry.merge(&sad, object_audio),
                None => entries.push(SinkEntry {
                    format: sad.format,
                    max_channels: u16::from(sad.max_channels),
                    sample_rates: sad.rates_hz.clone(),
                    object_audio,
                    native: Vec::new(),
                }),
            }
        }
        let bitstream = if entries.is_empty() {
            Bitstream::Unread(format!("{source} lists no audio descriptors"))
        } else {
            Bitstream::Listed(entries)
        };
        Reading::Read(Sink {
            name: name.to_string(),
            kind,
            source: source.to_string(),
            profile: None,
            bitstream,
        })
    }
}

fn object_audio_of(sad: &EldSad, detail: DescriptorDetail) -> Reading<bool> {
    if !sad.format.carries_object_audio() {
        return Reading::Read(false);
    }
    match detail {
        DescriptorDetail::Read => Reading::Read(sad.object_audio()),
        DescriptorDetail::Dropped => Reading::Unread(format!(
            "this reading drops the descriptor byte that flags object audio for {}",
            sad.format.label()
        )),
    }
}

impl SinkEntry {
    fn merge(&mut self, sad: &EldSad, object_audio: Reading<bool>) {
        self.max_channels = self.max_channels.max(u16::from(sad.max_channels));
        for rate in &sad.rates_hz {
            if !self.sample_rates.contains(rate) {
                self.sample_rates.push(*rate);
            }
        }
        self.sample_rates.sort_unstable();
        self.object_audio = match (&self.object_audio, object_audio) {
            (Reading::Read(true), _) | (_, Reading::Read(true)) => Reading::Read(true),
            (Reading::Read(false), Reading::Read(false)) => Reading::Read(false),
            (Reading::Unread(why), _) => Reading::Unread(why.clone()),
            (_, Reading::Unread(why)) => Reading::Unread(why),
        };
    }
}

pub(super) fn add_entry(
    entries: &mut Vec<SinkEntry>,
    format: EldFormat,
    rates: &[u32],
    channels: u16,
    object_audio: Reading<bool>,
    native: String,
) {
    match entries.iter_mut().find(|e| e.format == format) {
        Some(entry) => {
            if !entry.native.contains(&native) {
                entry.native.push(native);
            }
            entry.max_channels = entry.max_channels.max(channels);
            for rate in rates {
                if !entry.sample_rates.contains(rate) {
                    entry.sample_rates.push(*rate);
                }
            }
            entry.sample_rates.sort_unstable();
            let previous = std::mem::replace(&mut entry.object_audio, Reading::Read(false));
            entry.object_audio = merge_object_audio(previous, object_audio);
        }
        None => {
            let mut sample_rates = rates.to_vec();
            sample_rates.sort_unstable();
            entries.push(SinkEntry {
                format,
                max_channels: channels,
                sample_rates,
                object_audio,
                native: vec![native],
            });
        }
    }
}

fn merge_object_audio(a: Reading<bool>, b: Reading<bool>) -> Reading<bool> {
    match (a, b) {
        (Reading::Read(true), _) | (_, Reading::Read(true)) => Reading::Read(true),
        (Reading::Unread(why), _) | (_, Reading::Unread(why)) => Reading::Unread(why),
        _ => Reading::Read(false),
    }
}

fn yes_no(value: &Reading<bool>) -> String {
    match value {
        Reading::Read(true) => "yes".into(),
        Reading::Read(false) => "no".into(),
        Reading::Unread(why) => format!("unread ({why})"),
    }
}

pub fn text(reading: &SinkReading) -> String {
    let mut out = String::new();
    let sink = match reading {
        Reading::Unread(why) => return format!("sink: unread ({why})\n"),
        Reading::Read(sink) => sink,
    };
    let _ = writeln!(out, "sink: {} ({})", sink.name, sink.kind.label());
    let _ = writeln!(out, "source: {}", sink.source);
    if let Some(profile) = &sink.profile {
        let _ = writeln!(
            out,
            "profile: {} ({}) carries {} on {}",
            profile.name,
            profile.description,
            profile.route.label(),
            profile.card
        );
        if let Some(codec) = &profile.codec {
            let _ = writeln!(out, "codec: {codec}");
        }
        for port in &profile.ports {
            let _ = writeln!(
                out,
                "  port {} ({}): available {}",
                port.name,
                port.description,
                port.availability.label()
            );
        }
    }
    match &sink.bitstream {
        Bitstream::Absent(why) => {
            let _ = writeln!(out, "bitstream: none ({why})");
        }
        Bitstream::Unread(why) => {
            let _ = writeln!(out, "bitstream: unread ({why})");
        }
        Bitstream::Listed(entries) => {
            let _ = writeln!(out, "bitstream: {} formats", entries.len());
            for e in entries {
                let rates: Vec<String> = e.sample_rates.iter().map(u32::to_string).collect();
                let _ = writeln!(
                    out,
                    "  {} (code {}): {} channels, rates [{}] Hz, object audio {}",
                    e.format.label(),
                    e.format.code(),
                    e.max_channels,
                    rates.join(" "),
                    yes_no(&e.object_audio)
                );
                for native in &e.native {
                    let _ = writeln!(out, "    as the platform lists it: {native}");
                }
            }
        }
    }
    out
}

fn json_reading(value: &Reading<bool>) -> String {
    match value {
        Reading::Read(v) => format!("{{\"read\":{v}}}"),
        Reading::Unread(why) => format!("{{\"unread\":{}}}", json_string(why)),
    }
}

fn json_string(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

pub fn json(reading: &SinkReading) -> String {
    let sink = match reading {
        Reading::Unread(why) => return format!("{{\"unread\":{}}}", json_string(why)),
        Reading::Read(sink) => sink,
    };
    let bitstream = match &sink.bitstream {
        Bitstream::Absent(why) => format!("{{\"absent\":{}}}", json_string(why)),
        Bitstream::Unread(why) => format!("{{\"unread\":{}}}", json_string(why)),
        Bitstream::Listed(entries) => {
            let items: Vec<String> = entries
                .iter()
                .map(|e| {
                    let rates: Vec<String> = e.sample_rates.iter().map(u32::to_string).collect();
                    format!(
                        "{{\"format\":{},\"code\":{},\"max_channels\":{},\"sample_rates\":[{}],\"object_audio\":{},\"native\":[{}]}}",
                        json_string(&e.format.label()),
                        e.format.code(),
                        e.max_channels,
                        rates.join(","),
                        json_reading(&e.object_audio),
                        e.native
                            .iter()
                            .map(|n| json_string(n))
                            .collect::<Vec<_>>()
                            .join(",")
                    )
                })
                .collect();
            format!("{{\"listed\":[{}]}}", items.join(","))
        }
    };
    let profile = match &sink.profile {
        None => "null".to_string(),
        Some(p) => {
            let ports: Vec<String> = p
                .ports
                .iter()
                .map(|port| {
                    format!(
                        "{{\"name\":{},\"description\":{},\"available\":{}}}",
                        json_string(&port.name),
                        json_string(&port.description),
                        json_string(port.availability.label())
                    )
                })
                .collect();
            format!(
                "{{\"card\":{},\"name\":{},\"description\":{},\"route\":{},\"codec\":{},\"blocks_passthrough\":{},\"ports\":[{}]}}",
                json_string(&p.card),
                json_string(&p.name),
                json_string(&p.description),
                json_string(p.route.label()),
                p.codec.as_deref().map_or("null".into(), json_string),
                p.blocks_passthrough()
                    .as_deref()
                    .map_or("null".into(), json_string),
                ports.join(",")
            )
        }
    };
    format!(
        "{{\"name\":{},\"kind\":{},\"source\":{},\"profile\":{},\"bitstream\":{}}}",
        json_string(&sink.name),
        json_string(sink.kind.label()),
        json_string(&sink.source),
        profile,
        bitstream
    )
}

pub fn fully_read(reading: &SinkReading) -> bool {
    match reading {
        Reading::Unread(_) => false,
        Reading::Read(sink) => match &sink.bitstream {
            Bitstream::Unread(_) => false,
            Bitstream::Absent(_) => true,
            Bitstream::Listed(entries) => entries
                .iter()
                .all(|e| matches!(e.object_audio, Reading::Read(_))),
        },
    }
}

#[cfg(test)]
mod android_tests;
#[cfg(test)]
mod coreaudio_tests;
#[cfg(all(test, feature = "pipewire"))]
mod pipewire_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod wasapi_tests;
