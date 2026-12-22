use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use super::android_table::ObjectAudio;
use super::apple::NOT_RECORDED;
use super::eld::sad_rates_hz;
use super::{Bitstream, EldFormat, OutputKind, Reading, Sink, SinkReading, add_entry};

pub type Hresult = i32;

const CONTAINER_BITS: u16 = 16;

const CHANNEL_MASKS: [(u16, u32); 4] = [(2, 0x3), (4, 0x33), (6, 0x3f), (8, 0x63f)];

const FORM_FACTORS: [(u32, &str); 11] = [
    (0, "RemoteNetworkDevice"),
    (1, "Speakers"),
    (2, "LineLevel"),
    (3, "Headphones"),
    (4, "Microphone"),
    (5, "Headset"),
    (6, "Handset"),
    (7, "UnknownDigitalPassthrough"),
    (8, "SPDIF"),
    (9, "DigitalAudioDisplayDevice"),
    (10, "UnknownFormFactor"),
];

const ATMOS_NOT_FLAGGED: &str =
    "Windows has no IEC 61937 subtype that says this stream carries objects";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Iec61937 {
    DolbyDigital,
    DolbyDigitalPlus,
    DolbyDigitalPlusAtmos,
    Dts,
    DtsHd,
    DolbyMlp,
}

pub(super) struct Subtype {
    pub(super) id: Iec61937,
    pub(super) key: &'static str,
    pub(super) name: &'static str,
    pub(super) format: EldFormat,
    pub(super) object_audio: ObjectAudio,
}

pub(super) const SUBTYPES: [Subtype; 6] = [
    Subtype {
        id: Iec61937::DolbyDigital,
        key: "ac3",
        name: "KSDATAFORMAT_SUBTYPE_IEC61937_DOLBY_DIGITAL",
        format: EldFormat::Ac3,
        object_audio: ObjectAudio::No,
    },
    Subtype {
        id: Iec61937::DolbyDigitalPlus,
        key: "eac3",
        name: "KSDATAFORMAT_SUBTYPE_IEC61937_DOLBY_DIGITAL_PLUS",
        format: EldFormat::Eac3,
        object_audio: ObjectAudio::No,
    },
    Subtype {
        id: Iec61937::DolbyDigitalPlusAtmos,
        key: "eac3_atmos",
        name: "KSDATAFORMAT_SUBTYPE_IEC61937_DOLBY_DIGITAL_PLUS_ATMOS",
        format: EldFormat::Eac3,
        object_audio: ObjectAudio::Yes,
    },
    Subtype {
        id: Iec61937::Dts,
        key: "dts",
        name: "KSDATAFORMAT_SUBTYPE_IEC61937_DTS",
        format: EldFormat::Dts,
        object_audio: ObjectAudio::No,
    },
    Subtype {
        id: Iec61937::DtsHd,
        key: "dts_hd",
        name: "KSDATAFORMAT_SUBTYPE_IEC61937_DTS_HD",
        format: EldFormat::DtsHd,
        object_audio: ObjectAudio::NotListed(ATMOS_NOT_FLAGGED),
    },
    Subtype {
        id: Iec61937::DolbyMlp,
        key: "mlp",
        name: "KSDATAFORMAT_SUBTYPE_IEC61937_DOLBY_MLP",
        format: EldFormat::TrueHd,
        object_audio: ObjectAudio::NotListed(ATMOS_NOT_FLAGGED),
    },
];

impl Iec61937 {
    pub fn key(self) -> &'static str {
        SUBTYPES
            .iter()
            .find(|s| s.id == self)
            .map_or("unknown", |s| s.key)
    }
}

#[cfg(any(windows, test))]
pub fn channel_mask(channels: u16) -> Option<u32> {
    CHANNEL_MASKS
        .iter()
        .find(|(c, _)| *c == channels)
        .map(|(_, mask)| *mask)
}

#[cfg(test)]
pub(super) fn probe_channel_masks() -> &'static [(u16, u32)] {
    &CHANNEL_MASKS
}

pub fn container_bits() -> u16 {
    CONTAINER_BITS
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Probe {
    pub subtype: Iec61937,
    pub channels: u16,
    pub rate: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeviceFormat {
    pub channels: u16,
    pub rate: u32,
    pub bits: u16,
}

impl DeviceFormat {
    pub fn parse_waveformatex(blob: &[u8]) -> Option<DeviceFormat> {
        if blob.len() < 16 {
            return None;
        }
        Some(DeviceFormat {
            channels: u16::from_le_bytes([blob[2], blob[3]]),
            rate: u32::from_le_bytes([blob[4], blob[5], blob[6], blob[7]]),
            bits: u16::from_le_bytes([blob[14], blob[15]]),
        })
    }
}

pub trait WasapiApi {
    fn default_endpoint(&self) -> Result<Option<String>, Hresult>;
    fn endpoints(&self) -> Result<Vec<String>, Hresult>;
    fn name(&self, id: &str) -> Result<String, Hresult>;
    fn form_factor(&self, id: &str) -> Result<u32, Hresult>;
    fn enumerator(&self, id: &str) -> Result<String, Hresult>;
    fn device_format(&self, id: &str) -> Result<DeviceFormat, Hresult>;
    fn exclusive_supports(&self, id: &str, probe: Probe) -> Result<bool, Hresult>;
}

fn hr(code: Hresult) -> String {
    format!("0x{:08x}", code as u32)
}

pub fn form_factor_name(value: u32) -> Option<&'static str> {
    FORM_FACTORS
        .iter()
        .find(|(v, _)| *v == value)
        .map(|(_, name)| *name)
}

pub fn output_kind(
    form_factor: &Result<u32, Hresult>,
    enumerator: &Result<String, Hresult>,
) -> OutputKind {
    let name = match form_factor {
        Ok(value) => form_factor_name(*value),
        Err(_) => None,
    };
    if name == Some("DigitalAudioDisplayDevice") {
        return OutputKind::Hdmi;
    }
    if let Ok(enumerator) = enumerator {
        if enumerator.eq_ignore_ascii_case("USB") {
            return OutputKind::Usb;
        }
        if enumerator.to_ascii_uppercase().starts_with("BTH") {
            return OutputKind::Bluetooth;
        }
    }
    match (form_factor, name) {
        (Err(code), _) => OutputKind::Other(format!("form factor unread, HRESULT {}", hr(*code))),
        (Ok(value), None) => OutputKind::Other(format!("form factor {value}")),
        (Ok(_), Some("Speakers" | "LineLevel")) => OutputKind::Speakers,
        (Ok(_), Some("SPDIF")) => OutputKind::Spdif,
        (Ok(_), Some(other)) => OutputKind::Other(other.to_ascii_lowercase()),
    }
}

fn probe_rates(api: &dyn WasapiApi, id: &str) -> Vec<u32> {
    let mut rates = sad_rates_hz().to_vec();
    if let Ok(format) = api.device_format(id) {
        if !rates.contains(&format.rate) {
            rates.push(format.rate);
        }
    }
    rates.sort_unstable();
    rates
}

fn bitstream_of(api: &dyn WasapiApi, id: &str) -> Bitstream {
    let rates = probe_rates(api, id);
    let mut entries = Vec::new();
    let mut asked = 0usize;
    let mut failed = 0usize;
    let mut first_failure: Option<Hresult> = None;
    for subtype in &SUBTYPES {
        for (channels, _) in CHANNEL_MASKS {
            let mut accepted = Vec::new();
            for rate in &rates {
                asked += 1;
                let probe = Probe {
                    subtype: subtype.id,
                    channels,
                    rate: *rate,
                };
                match api.exclusive_supports(id, probe) {
                    Ok(true) => accepted.push(*rate),
                    Ok(false) => {}
                    Err(code) => {
                        failed += 1;
                        first_failure.get_or_insert(code);
                    }
                }
            }
            if accepted.is_empty() {
                continue;
            }
            let listed: Vec<String> = accepted.iter().map(u32::to_string).collect();
            add_entry(
                &mut entries,
                subtype.format,
                &accepted,
                channels,
                subtype.object_audio.reading(),
                format!(
                    "{} carrier {channels} channels [{}] Hz {} bit",
                    subtype.name,
                    listed.join(" "),
                    container_bits()
                ),
            );
        }
    }
    let failure = first_failure.map(|code| {
        format!(
            "IAudioClient::IsFormatSupported in exclusive mode failed for {failed} of {asked} queries, first HRESULT {}",
            hr(code)
        )
    });
    match (entries.is_empty(), failure) {
        (false, None) => Bitstream::Listed(entries),
        (false, Some(why)) => {
            entries[0].native.push(format!("unanswered: {why}"));
            Bitstream::Listed(entries)
        }
        (true, Some(why)) => Bitstream::Unread(why),
        (true, None) => Bitstream::Absent(
            "IAudioClient::IsFormatSupported refused every IEC 61937 subtype in exclusive mode"
                .into(),
        ),
    }
}

pub fn sink_of(api: &dyn WasapiApi, id: &str) -> SinkReading {
    let name = api
        .name(id)
        .unwrap_or_else(|code| format!("audio endpoint {id} (name unread, HRESULT {})", hr(code)));
    let kind = output_kind(&api.form_factor(id), &api.enumerator(id));
    Reading::Read(Sink {
        name,
        kind,
        source: "WASAPI IAudioClient::IsFormatSupported, exclusive mode, IEC 61937 subtypes".into(),
        profile: None,
        bitstream: bitstream_of(api, id),
    })
}

#[cfg(any(windows, test))]
pub fn read_default(api: &dyn WasapiApi) -> SinkReading {
    match api.default_endpoint() {
        Ok(Some(id)) => sink_of(api, &id),
        Ok(None) => Reading::Unread("Windows has no default render endpoint".into()),
        Err(code) => Reading::Unread(format!(
            "IMMDeviceEnumerator::GetDefaultAudioEndpoint failed with HRESULT {}",
            hr(code)
        )),
    }
}

pub fn read_all(api: &dyn WasapiApi) -> Vec<SinkReading> {
    match api.endpoints() {
        Ok(ids) if ids.is_empty() => vec![Reading::Unread(
            "Windows has no active render endpoint".into(),
        )],
        Ok(ids) => ids.iter().map(|id| sink_of(api, id)).collect(),
        Err(code) => vec![Reading::Unread(format!(
            "IMMDeviceEnumerator::EnumAudioEndpoints failed with HRESULT {}",
            hr(code)
        ))],
    }
}

fn result_word<T>(value: &Result<T, Hresult>, ok: impl Fn(&T) -> String) -> String {
    match value {
        Ok(v) => ok(v),
        Err(code) => format!("err:{:08x}", *code as u32),
    }
}

pub fn record(api: &dyn WasapiApi) -> String {
    let mut out = String::new();
    let default = api.default_endpoint();
    let ids = match api.endpoints() {
        Ok(ids) => ids,
        Err(code) => {
            let _ = writeln!(
                out,
                "default {}",
                result_word(&default, |d| d.clone().unwrap_or_else(|| "none".into()))
            );
            let _ = writeln!(out, "endpoints err:{:08x}", code as u32);
            return out;
        }
    };
    let placeholder = |real: &str| match ids.iter().position(|id| id == real) {
        Some(index) => format!("{{ENDPOINT-{}}}", index + 1),
        None => "{ENDPOINT-0}".to_string(),
    };
    let _ = writeln!(
        out,
        "default {}",
        result_word(&default, |d| d
            .as_deref()
            .map_or_else(|| "none".into(), &placeholder))
    );
    let shown: Vec<String> = ids.iter().map(|id| placeholder(id)).collect();
    let _ = writeln!(out, "endpoints {}", shown.join(" "));
    for (real, id) in ids.iter().zip(&shown) {
        match api.name(real) {
            Ok(name) => {
                let _ = writeln!(out, "name {id} {name}");
            }
            Err(code) => {
                let _ = writeln!(out, "name {id} err:{:08x}", code as u32);
            }
        }
        let _ = writeln!(
            out,
            "form-factor {id} {}",
            result_word(&api.form_factor(real), u32::to_string)
        );
        match api.enumerator(real) {
            Ok(name) => {
                let _ = writeln!(out, "enumerator {id} {name}");
            }
            Err(code) => {
                let _ = writeln!(out, "enumerator {id} err:{:08x}", code as u32);
            }
        }
        let _ = writeln!(
            out,
            "device-format {id} {}",
            result_word(&api.device_format(real), |f| format!(
                "{} {} {}",
                f.channels, f.rate, f.bits
            ))
        );
        for subtype in &SUBTYPES {
            for (channels, _) in CHANNEL_MASKS {
                for rate in probe_rates(api, real) {
                    let probe = Probe {
                        subtype: subtype.id,
                        channels,
                        rate,
                    };
                    match api.exclusive_supports(real, probe) {
                        Ok(false) => {}
                        Ok(true) => {
                            let _ = writeln!(
                                out,
                                "supported {id} {} {channels} {rate} yes",
                                subtype.key
                            );
                        }
                        Err(code) => {
                            let _ = writeln!(
                                out,
                                "supported {id} {} {channels} {rate} err:{:08x}",
                                subtype.key, code as u32
                            );
                        }
                    }
                }
            }
        }
        let _ = writeln!(out, "rest {id} no");
    }
    out
}

#[derive(Default)]
pub struct RecordedWasapi {
    default: Option<Result<Option<String>, Hresult>>,
    endpoints: Option<Result<Vec<String>, Hresult>>,
    names: BTreeMap<String, Result<String, Hresult>>,
    form_factors: BTreeMap<String, Result<u32, Hresult>>,
    enumerators: BTreeMap<String, Result<String, Hresult>>,
    formats: BTreeMap<String, Result<DeviceFormat, Hresult>>,
    answers: BTreeMap<(String, &'static str, u16, u32), Result<bool, Hresult>>,
    rest_no: BTreeSet<String>,
}

fn code_of(word: &str) -> Result<Option<Hresult>, String> {
    match word.strip_prefix("err:") {
        Some(hex) => u32::from_str_radix(hex, 16)
            .map(|v| Some(v as Hresult))
            .map_err(|_| format!("bad HRESULT {word}")),
        None => Ok(None),
    }
}

fn number<T: std::str::FromStr>(word: &str) -> Result<T, String> {
    word.parse().map_err(|_| format!("bad number {word}"))
}

impl RecordedWasapi {
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut api = RecordedWasapi::default();
        for (n, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            api.line(line)
                .map_err(|why| format!("line {}: {why}", n + 1))?;
        }
        Ok(api)
    }

    fn line(&mut self, line: &str) -> Result<(), String> {
        let (key, rest) = line.split_once(' ').unwrap_or((line, ""));
        let words: Vec<&str> = rest.split_whitespace().collect();
        let id = || -> Result<String, String> {
            words
                .first()
                .map(|w| w.to_string())
                .ok_or("missing id".into())
        };
        let tail = || rest.split_once(' ').map_or("", |x| x.1).trim().to_string();
        let second = || words.get(1).copied().ok_or("missing value".to_string());
        match key {
            "default" => {
                let word = words.first().ok_or("missing value")?;
                self.default = Some(match code_of(word)? {
                    Some(code) => Err(code),
                    None if *word == "none" => Ok(None),
                    None => Ok(Some(word.to_string())),
                });
            }
            "endpoints" => {
                self.endpoints = Some(
                    match words.first().map(|w| code_of(w)).transpose()?.flatten() {
                        Some(code) => Err(code),
                        None => Ok(words.iter().map(|w| w.to_string()).collect()),
                    },
                );
            }
            "name" | "enumerator" => {
                let value = tail();
                let parsed = match code_of(&value)? {
                    Some(code) => Err(code),
                    None => Ok(value),
                };
                let map = if key == "name" {
                    &mut self.names
                } else {
                    &mut self.enumerators
                };
                map.insert(id()?, parsed);
            }
            "form-factor" => {
                let value = second()?;
                let parsed = match code_of(value)? {
                    Some(code) => Err(code),
                    None => Ok(number(value)?),
                };
                self.form_factors.insert(id()?, parsed);
            }
            "device-format" => {
                let parsed = match code_of(second()?)? {
                    Some(code) => Err(code),
                    None => {
                        if words.len() != 4 {
                            return Err("device-format needs ID CHANNELS RATE BITS".into());
                        }
                        Ok(DeviceFormat {
                            channels: number(words[1])?,
                            rate: number(words[2])?,
                            bits: number(words[3])?,
                        })
                    }
                };
                self.formats.insert(id()?, parsed);
            }
            "supported" => {
                if words.len() != 5 {
                    return Err("supported needs ID SUBTYPE CHANNELS RATE yes|no|err:HEX".into());
                }
                let subtype = SUBTYPES
                    .iter()
                    .find(|s| s.key == words[1])
                    .ok_or_else(|| format!("unknown subtype {}", words[1]))?;
                let answer = match (words[4], code_of(words[4])?) {
                    (_, Some(code)) => Err(code),
                    ("yes", _) => Ok(true),
                    ("no", _) => Ok(false),
                    (other, _) => return Err(format!("bad answer {other}")),
                };
                self.answers.insert(
                    (id()?, subtype.key, number(words[2])?, number(words[3])?),
                    answer,
                );
            }
            "rest" => {
                if second()? != "no" {
                    return Err("rest only says no".into());
                }
                self.rest_no.insert(id()?);
            }
            other => return Err(format!("unknown key {other}")),
        }
        Ok(())
    }
}

impl WasapiApi for RecordedWasapi {
    fn default_endpoint(&self) -> Result<Option<String>, Hresult> {
        self.default.clone().unwrap_or(Err(NOT_RECORDED))
    }

    fn endpoints(&self) -> Result<Vec<String>, Hresult> {
        self.endpoints.clone().unwrap_or(Err(NOT_RECORDED))
    }

    fn name(&self, id: &str) -> Result<String, Hresult> {
        self.names.get(id).cloned().unwrap_or(Err(NOT_RECORDED))
    }

    fn form_factor(&self, id: &str) -> Result<u32, Hresult> {
        self.form_factors
            .get(id)
            .cloned()
            .unwrap_or(Err(NOT_RECORDED))
    }

    fn enumerator(&self, id: &str) -> Result<String, Hresult> {
        self.enumerators
            .get(id)
            .cloned()
            .unwrap_or(Err(NOT_RECORDED))
    }

    fn device_format(&self, id: &str) -> Result<DeviceFormat, Hresult> {
        self.formats.get(id).cloned().unwrap_or(Err(NOT_RECORDED))
    }

    fn exclusive_supports(&self, id: &str, probe: Probe) -> Result<bool, Hresult> {
        let key = (
            id.to_string(),
            probe.subtype.key(),
            probe.channels,
            probe.rate,
        );
        match self.answers.get(&key) {
            Some(answer) => *answer,
            None if self.rest_no.contains(id) => Ok(false),
            None => Err(NOT_RECORDED),
        }
    }
}
