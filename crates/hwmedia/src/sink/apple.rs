use std::collections::BTreeMap;

use super::{Bitstream, EldFormat, OutputKind, Reading, Sink, SinkEntry, SinkReading};

pub type Status = i32;

const FOURCC_LINEAR_PCM: u32 = u32::from_be_bytes(*b"lpcm");

const AC3_IDS: [[u8; 4]; 3] = [*b"cac3", *b"ac-3", *b"iac3"];
const EAC3_IDS: [[u8; 4]; 5] = [*b"cec3", *b"ec-3", *b"cc+3", *b"cd+3", *b"ice3"];
const TRUEHD_IDS: [[u8; 4]; 2] = [*b"mtct", *b"mtc+"];
const OBJECT_AUDIO_IDS: [[u8; 4]; 3] = [*b"cc+3", *b"cd+3", *b"mtc+"];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PhysicalFormat {
    pub format_id: u32,
    pub sample_rate: f64,
    pub rate_min: f64,
    pub rate_max: f64,
    pub channels: u32,
    pub bits: u32,
}

pub trait CoreAudioApi {
    fn default_output(&self) -> Result<u32, Status>;
    fn devices(&self) -> Result<Vec<u32>, Status>;
    fn name(&self, device: u32) -> Result<String, Status>;
    fn transport(&self, device: u32) -> Result<u32, Status>;
    fn output_streams(&self, device: u32) -> Result<Vec<u32>, Status>;
    fn physical_formats(&self, stream: u32) -> Result<Vec<PhysicalFormat>, Status>;
}

pub fn fourcc(id: u32) -> String {
    let bytes = id.to_be_bytes();
    if bytes.iter().all(|b| (0x20..0x7f).contains(b)) {
        String::from_utf8_lossy(&bytes).into_owned()
    } else {
        format!("0x{id:08x}")
    }
}

pub fn output_kind(transport: u32) -> OutputKind {
    let id = transport.to_be_bytes();
    match &id {
        b"bltn" => OutputKind::Speakers,
        b"hdmi" | b"dprt" => OutputKind::Hdmi,
        b"blue" | b"blea" => OutputKind::Bluetooth,
        b"usb " => OutputKind::Other("usb".into()),
        b"airp" => OutputKind::Other("airplay".into()),
        b"virt" => OutputKind::Other("virtual".into()),
        b"grup" => OutputKind::Other("aggregate".into()),
        b"pci " => OutputKind::Other("pci".into()),
        b"thun" => OutputKind::Other("thunderbolt".into()),
        b"1394" => OutputKind::Other("firewire".into()),
        b"eavb" => OutputKind::Other("avb".into()),
        _ if transport == 0 => OutputKind::Other("unknown transport".into()),
        _ => OutputKind::Other(format!("transport {}", fourcc(transport))),
    }
}

fn format_of(id: u32) -> Option<EldFormat> {
    let bytes = id.to_be_bytes();
    if AC3_IDS.contains(&bytes) {
        Some(EldFormat::Ac3)
    } else if EAC3_IDS.contains(&bytes) {
        Some(EldFormat::Eac3)
    } else if TRUEHD_IDS.contains(&bytes) {
        Some(EldFormat::TrueHd)
    } else {
        None
    }
}

fn object_audio_of(format: EldFormat, id: u32) -> Reading<bool> {
    if OBJECT_AUDIO_IDS.contains(&id.to_be_bytes()) {
        Reading::Read(true)
    } else if format.carries_object_audio() {
        Reading::Unread(format!(
            "CoreAudio format id {} does not say whether it carries object audio",
            fourcc(id)
        ))
    } else {
        Reading::Read(false)
    }
}

fn native_label(f: &PhysicalFormat) -> String {
    format!(
        "{} {} channels {} Hz {} bit",
        fourcc(f.format_id),
        f.channels,
        f.sample_rate,
        f.bits
    )
}

fn merge_object(into: &mut Reading<bool>, other: Reading<bool>) {
    *into = match (&*into, other) {
        (Reading::Read(true), _) | (_, Reading::Read(true)) => Reading::Read(true),
        (Reading::Read(false), Reading::Read(false)) => Reading::Read(false),
        (Reading::Unread(why), _) => Reading::Unread(why.clone()),
        (_, Reading::Unread(why)) => Reading::Unread(why),
    };
}

fn bitstream_of(api: &dyn CoreAudioApi, device: u32) -> Bitstream {
    let streams = match api.output_streams(device) {
        Ok(streams) => streams,
        Err(status) => {
            return Bitstream::Unread(format!(
                "CoreAudio output streams of the device failed with OSStatus {status}"
            ));
        }
    };
    let mut entries: Vec<SinkEntry> = Vec::new();
    let mut failures: Vec<String> = Vec::new();
    let mut answered = 0;
    for stream in &streams {
        let formats = match api.physical_formats(*stream) {
            Ok(formats) => formats,
            Err(status) => {
                failures.push(format!(
                    "available physical formats of stream {stream} failed with OSStatus {status}"
                ));
                continue;
            }
        };
        answered += 1;
        for f in formats {
            if f.format_id == FOURCC_LINEAR_PCM {
                continue;
            }
            let Some(format) = format_of(f.format_id) else {
                continue;
            };
            let channels = u16::try_from(f.channels).unwrap_or(u16::MAX);
            let mut rates = vec![f.sample_rate];
            if f.rate_min != f.rate_max {
                rates.push(f.rate_min);
                rates.push(f.rate_max);
            }
            let object_audio = object_audio_of(format, f.format_id);
            let native = native_label(&f);
            match entries.iter_mut().find(|e| e.format == format) {
                Some(entry) => {
                    entry.max_channels = entry.max_channels.max(channels);
                    for rate in &rates {
                        let rate = *rate as u32;
                        if !entry.sample_rates.contains(&rate) {
                            entry.sample_rates.push(rate);
                        }
                    }
                    entry.sample_rates.sort_unstable();
                    if !entry.native.contains(&native) {
                        entry.native.push(native);
                    }
                    merge_object(&mut entry.object_audio, object_audio);
                }
                None => {
                    let mut sample_rates: Vec<u32> = rates.iter().map(|r| *r as u32).collect();
                    sample_rates.sort_unstable();
                    sample_rates.dedup();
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
    }
    if !entries.is_empty() {
        return Bitstream::Listed(entries);
    }
    if answered == 0 && !failures.is_empty() {
        return Bitstream::Unread(failures.join("; "));
    }
    if streams.is_empty() {
        return Bitstream::Absent("the device has no output stream".into());
    }
    let mut why = format!(
        "CoreAudio lists no encoded physical format on the {} output streams",
        streams.len()
    );
    if !failures.is_empty() {
        why.push_str(&format!(" it could read ({})", failures.join("; ")));
        return Bitstream::Unread(why);
    }
    Bitstream::Absent(why)
}

pub fn sink_of(api: &dyn CoreAudioApi, device: u32) -> SinkReading {
    let name = api
        .name(device)
        .unwrap_or_else(|status| format!("audio device {device} (name unread, OSStatus {status})"));
    let kind = match api.transport(device) {
        Ok(transport) => output_kind(transport),
        Err(status) => OutputKind::Other(format!("transport unread, OSStatus {status}")),
    };
    Reading::Read(Sink {
        name,
        kind,
        source: "CoreAudio kAudioStreamPropertyAvailablePhysicalFormats".into(),
        profile: None,
        bitstream: bitstream_of(api, device),
    })
}

fn has_output(api: &dyn CoreAudioApi, device: u32) -> bool {
    api.output_streams(device)
        .map(|s| !s.is_empty())
        .unwrap_or(true)
}

pub fn read_default(api: &dyn CoreAudioApi) -> SinkReading {
    match api.default_output() {
        Ok(0) => Reading::Unread("CoreAudio has no default output device".into()),
        Ok(device) => sink_of(api, device),
        Err(status) => Reading::Unread(format!(
            "CoreAudio default output device failed with OSStatus {status}"
        )),
    }
}

pub fn read_all(api: &dyn CoreAudioApi) -> Vec<SinkReading> {
    match api.devices() {
        Ok(devices) => devices
            .into_iter()
            .filter(|d| has_output(api, *d))
            .map(|d| sink_of(api, d))
            .collect(),
        Err(status) => vec![Reading::Unread(format!(
            "CoreAudio device list failed with OSStatus {status}"
        ))],
    }
}

pub fn record(api: &dyn CoreAudioApi) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    let status = |r: &Result<u32, Status>| match r {
        Ok(v) => v.to_string(),
        Err(s) => format!("error{s}"),
    };
    let _ = writeln!(out, "default {}", status(&api.default_output()));
    let devices = match api.devices() {
        Ok(d) => d,
        Err(s) => {
            let _ = writeln!(out, "devices error{s}");
            return out;
        }
    };
    let _ = writeln!(
        out,
        "devices {}",
        devices
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(" ")
    );
    for d in devices {
        match api.name(d) {
            Ok(n) => {
                let _ = writeln!(out, "name {d} {n}");
            }
            Err(s) => {
                let _ = writeln!(out, "name {d} error{s}");
            }
        }
        let _ = writeln!(out, "transport {d} {}", status(&api.transport(d)));
        let streams = match api.output_streams(d) {
            Ok(s) => s,
            Err(s) => {
                let _ = writeln!(out, "streams {d} error{s}");
                continue;
            }
        };
        let _ = writeln!(
            out,
            "streams {d} {}",
            streams
                .iter()
                .map(u32::to_string)
                .collect::<Vec<_>>()
                .join(" ")
        );
        for s in streams {
            match api.physical_formats(s) {
                Ok(formats) => {
                    for f in formats {
                        let _ = writeln!(
                            out,
                            "format {s} {:08x} {} {} {} {} {}",
                            f.format_id, f.sample_rate, f.rate_min, f.rate_max, f.channels, f.bits
                        );
                    }
                    let _ = writeln!(out, "formats-end {s}");
                }
                Err(e) => {
                    let _ = writeln!(out, "formats {s} error{e}");
                }
            }
        }
    }
    out
}

#[derive(Default)]
pub struct RecordedApi {
    default: Option<Result<u32, Status>>,
    devices: Option<Result<Vec<u32>, Status>>,
    names: BTreeMap<u32, Result<String, Status>>,
    transports: BTreeMap<u32, Result<u32, Status>>,
    streams: BTreeMap<u32, Result<Vec<u32>, Status>>,
    formats: BTreeMap<u32, Result<Vec<PhysicalFormat>, Status>>,
}

fn status_or<T>(
    word: &str,
    parse: impl Fn(&str) -> Result<T, String>,
) -> Result<Result<T, Status>, String> {
    match word.strip_prefix("error") {
        Some(code) => code
            .parse()
            .map(Err)
            .map_err(|_| format!("bad status {word}")),
        None => parse(word).map(Ok),
    }
}

fn number<T: std::str::FromStr>(word: &str) -> Result<T, String> {
    word.parse().map_err(|_| format!("bad number {word}"))
}

fn numbers(words: &[&str]) -> Result<Vec<u32>, String> {
    words.iter().map(|w| number(w)).collect()
}

impl RecordedApi {
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut api = RecordedApi::default();
        for (n, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() {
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
        let id = |i: usize| -> Result<u32, String> { number(words.get(i).ok_or("missing id")?) };
        match key {
            "default" => self.default = Some(status_or(words.first().ok_or("missing")?, number)?),
            "devices" => {
                self.devices = Some(match words.first().and_then(|w| w.strip_prefix("error")) {
                    Some(code) => Err(number(code)?),
                    None => Ok(numbers(&words)?),
                })
            }
            "name" => {
                let device = id(0)?;
                let value = rest.split_once(' ').map(|x| x.1).unwrap_or("").trim();
                let parsed = match value.strip_prefix("error") {
                    Some(code) if code.parse::<i32>().is_ok() => Err(number(code)?),
                    _ => Ok(value.to_string()),
                };
                self.names.insert(device, parsed);
            }
            "transport" => {
                let value = status_or(words.get(1).ok_or("missing")?, number)?;
                self.transports.insert(id(0)?, value);
            }
            "streams" => {
                let value = match words.get(1).and_then(|w| w.strip_prefix("error")) {
                    Some(code) => Err(number(code)?),
                    None => Ok(numbers(&words[1..])?),
                };
                self.streams.insert(id(0)?, value);
            }
            "format" => {
                if words.len() != 7 {
                    return Err("format needs 7 fields".into());
                }
                let stream = id(0)?;
                let format = PhysicalFormat {
                    format_id: u32::from_str_radix(words[1], 16)
                        .map_err(|_| format!("bad id {}", words[1]))?,
                    sample_rate: number(words[2])?,
                    rate_min: number(words[3])?,
                    rate_max: number(words[4])?,
                    channels: number(words[5])?,
                    bits: number(words[6])?,
                };
                match self.formats.entry(stream).or_insert_with(|| Ok(Vec::new())) {
                    Ok(list) => list.push(format),
                    Err(_) => return Err("format after an error".into()),
                }
            }
            "formats-end" => {
                self.formats.entry(id(0)?).or_insert_with(|| Ok(Vec::new()));
            }
            "formats" => {
                let code = words
                    .get(1)
                    .and_then(|w| w.strip_prefix("error"))
                    .ok_or("expected error")?;
                self.formats.insert(id(0)?, Err(number(code)?));
            }
            other => return Err(format!("unknown key {other}")),
        }
        Ok(())
    }
}

pub const NOT_RECORDED: Status = -1;

impl CoreAudioApi for RecordedApi {
    fn default_output(&self) -> Result<u32, Status> {
        self.default.unwrap_or(Err(NOT_RECORDED))
    }

    fn devices(&self) -> Result<Vec<u32>, Status> {
        self.devices.clone().unwrap_or(Err(NOT_RECORDED))
    }

    fn name(&self, device: u32) -> Result<String, Status> {
        self.names
            .get(&device)
            .cloned()
            .unwrap_or(Err(NOT_RECORDED))
    }

    fn transport(&self, device: u32) -> Result<u32, Status> {
        self.transports
            .get(&device)
            .cloned()
            .unwrap_or(Err(NOT_RECORDED))
    }

    fn output_streams(&self, device: u32) -> Result<Vec<u32>, Status> {
        self.streams
            .get(&device)
            .cloned()
            .unwrap_or(Err(NOT_RECORDED))
    }

    fn physical_formats(&self, stream: u32) -> Result<Vec<PhysicalFormat>, Status> {
        self.formats
            .get(&stream)
            .cloned()
            .unwrap_or(Err(NOT_RECORDED))
    }
}
