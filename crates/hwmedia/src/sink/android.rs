use super::android_table::{self as table, ObjectAudio};
use super::eld::sad_rates_hz;
use super::{Bitstream, OutputKind, Reading, Sink, SinkEntry, SinkReading};

pub const DIRECT_PROFILES_API: i32 = 33;
pub const DEVICE_PROFILES_API: i32 = 31;
pub const DIRECT_PLAYBACK_API: i32 = 29;

const SOURCE_DIRECT: &str = "AudioManager.getDirectProfilesForAttributes (API 33)";
const SOURCE_DEVICE: &str = "AudioDeviceInfo.getAudioProfiles (API 31)";
const SOURCE_PROBE: &str = "AudioTrack.isDirectPlaybackSupported (API 29)";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Profile {
    pub encoding: i32,
    pub sample_rates: Vec<u32>,
    pub channel_masks: Vec<i32>,
    pub channel_index_masks: Vec<i32>,
    pub encapsulation: i32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Output {
    pub id: i32,
    pub device_type: i32,
    pub name: String,
    pub profiles: Vec<Profile>,
}

pub trait AudioSystem {
    fn api_level(&self) -> Result<i32, String>;
    fn outputs(&self) -> Result<Vec<Output>, String>;
    fn routed_output_ids(&self) -> Result<Vec<i32>, String>;
    fn direct_profiles(&self) -> Result<Vec<Profile>, String>;
    fn direct_playback_supported(
        &self,
        encoding: i32,
        sample_rate: u32,
        channel_mask: i32,
    ) -> Result<bool, String>;
}

pub struct NoJavaVm(pub String);

impl AudioSystem for NoJavaVm {
    fn api_level(&self) -> Result<i32, String> {
        Err(self.0.clone())
    }
    fn outputs(&self) -> Result<Vec<Output>, String> {
        Err(self.0.clone())
    }
    fn routed_output_ids(&self) -> Result<Vec<i32>, String> {
        Err(self.0.clone())
    }
    fn direct_profiles(&self) -> Result<Vec<Profile>, String> {
        Err(self.0.clone())
    }
    fn direct_playback_supported(&self, _: i32, _: u32, _: i32) -> Result<bool, String> {
        Err(self.0.clone())
    }
}

fn channel_count(mask: i32) -> u16 {
    mask.count_ones() as u16
}

fn object_audio(encoding: table::Encoding) -> Reading<bool> {
    match encoding.object_audio {
        ObjectAudio::Yes => Reading::Read(true),
        ObjectAudio::No => Reading::Read(false),
        ObjectAudio::NotListed(why) => Reading::Unread(why.into()),
    }
}

fn merge_object_audio(a: Reading<bool>, b: Reading<bool>) -> Reading<bool> {
    match (a, b) {
        (Reading::Read(true), _) | (_, Reading::Read(true)) => Reading::Read(true),
        (Reading::Unread(why), _) | (_, Reading::Unread(why)) => Reading::Unread(why),
        _ => Reading::Read(false),
    }
}

fn add_entry(
    entries: &mut Vec<SinkEntry>,
    encoding: table::Encoding,
    rates: &[u32],
    channels: u16,
) {
    let object = object_audio(encoding);
    let native = table::encoding_name(encoding.code);
    match entries.iter_mut().find(|e| e.format == encoding.format) {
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
            entry.object_audio = merge_object_audio(previous, object);
        }
        None => {
            let mut sample_rates = rates.to_vec();
            sample_rates.sort_unstable();
            entries.push(SinkEntry {
                format: encoding.format,
                max_channels: channels,
                sample_rates,
                object_audio: object,
                native: vec![native],
            });
        }
    }
}

fn entries_from_profiles(profiles: &[Profile]) -> Vec<SinkEntry> {
    let mut entries = Vec::new();
    for profile in profiles {
        let Some(encoding) = table::encoding(profile.encoding) else {
            continue;
        };
        let channels = profile
            .channel_masks
            .iter()
            .chain(&profile.channel_index_masks)
            .map(|m| channel_count(*m))
            .max()
            .unwrap_or(0);
        add_entry(&mut entries, encoding, &profile.sample_rates, channels);
    }
    entries
}

fn listed(entries: Vec<SinkEntry>, none: &str) -> Bitstream {
    if entries.is_empty() {
        Bitstream::Absent(none.into())
    } else {
        Bitstream::Listed(entries)
    }
}

fn sink_name(output: &Output) -> String {
    format!("{} ({})", output.name, table::type_name(output.device_type))
}

fn output_sink(output: &Output, source: &str, bitstream: Bitstream) -> SinkReading {
    Reading::Read(Sink {
        name: sink_name(output),
        kind: table::output_kind(output.device_type),
        source: source.into(),
        bitstream,
    })
}

fn probe_entries(system: &dyn AudioSystem) -> Result<Vec<SinkEntry>, String> {
    let mut entries = Vec::new();
    for encoding in table::ENCODINGS {
        let mut rates = Vec::new();
        let mut channels = 0;
        for &rate in sad_rates_hz() {
            for mask in table::PROBE_CHANNEL_MASKS {
                if system.direct_playback_supported(encoding.code, rate, mask)? {
                    if !rates.contains(&rate) {
                        rates.push(rate);
                    }
                    channels = channels.max(channel_count(mask));
                }
            }
        }
        if !rates.is_empty() {
            add_entry(&mut entries, encoding, &rates, channels);
        }
    }
    Ok(entries)
}

fn read_probe(system: &dyn AudioSystem, api: i32) -> SinkReading {
    let source = format!("{SOURCE_PROBE}, API {api} cannot say which output the answer is for");
    match probe_entries(system) {
        Err(why) => Reading::Unread(format!("{SOURCE_PROBE} failed: {why}")),
        Ok(entries) => Reading::Read(Sink {
            name: "default audio route".into(),
            kind: OutputKind::Other("unread".into()),
            source,
            bitstream: listed(
                entries,
                "isDirectPlaybackSupported accepted no compressed format on the default route",
            ),
        }),
    }
}

pub fn read_all(system: &dyn AudioSystem) -> Vec<SinkReading> {
    let api = match system.api_level() {
        Ok(api) => api,
        Err(why) => return vec![Reading::Unread(why)],
    };
    if api < DIRECT_PLAYBACK_API {
        return vec![Reading::Unread(format!(
            "Android API {api} is below {DIRECT_PLAYBACK_API}, the first with a direct playback query"
        ))];
    }
    if api < DEVICE_PROFILES_API {
        return vec![read_probe(system, api)];
    }
    let mut outputs = match system.outputs() {
        Ok(outputs) => outputs,
        Err(why) => {
            return vec![Reading::Unread(format!(
                "AudioManager.getDevices failed: {why}"
            ))];
        }
    };
    if outputs.is_empty() {
        return vec![Reading::Unread(
            "AudioManager.getDevices lists no output".into(),
        )];
    }
    outputs.sort_by_key(|o| table::output_rank(o.device_type));
    let routed = if api >= DIRECT_PROFILES_API {
        system.routed_output_ids().unwrap_or_default()
    } else {
        Vec::new()
    };
    let direct = if api >= DIRECT_PROFILES_API && !routed.is_empty() {
        Some(system.direct_profiles())
    } else {
        None
    };
    let none = "the output lists no compressed format";
    let mut readings: Vec<(bool, SinkReading)> = outputs
        .iter()
        .map(|output| {
            let is_routed = routed.contains(&output.id);
            let reading = match (&direct, is_routed) {
                (Some(Ok(profiles)), true) => output_sink(
                    output,
                    SOURCE_DIRECT,
                    listed(entries_from_profiles(profiles), none),
                ),
                (Some(Err(why)), true) => output_sink(
                    output,
                    SOURCE_DIRECT,
                    Bitstream::Unread(format!("getDirectProfilesForAttributes failed: {why}")),
                ),
                _ => output_sink(
                    output,
                    SOURCE_DEVICE,
                    listed(entries_from_profiles(&output.profiles), none),
                ),
            };
            (is_routed, reading)
        })
        .collect();
    readings.sort_by_key(|(is_routed, _)| !*is_routed);
    readings.into_iter().map(|(_, r)| r).collect()
}

pub fn read_with(system: &dyn AudioSystem) -> SinkReading {
    best(read_all(system))
}

pub fn best(readings: Vec<SinkReading>) -> SinkReading {
    readings
        .into_iter()
        .next()
        .unwrap_or_else(|| Reading::Unread("no output reading".into()))
}

#[cfg(target_os = "android")]
pub fn system() -> Box<dyn AudioSystem> {
    match super::android_jni::JniAudioSystem::from_ndk_context() {
        Ok(system) => Box::new(system),
        Err(why) => Box::new(NoJavaVm(why)),
    }
}

pub fn no_java_vm_reason() -> String {
    "the app passed no JavaVM and Context: call ndk_context::initialize_android_context, or run inside an app that does, before reading the sink".into()
}
