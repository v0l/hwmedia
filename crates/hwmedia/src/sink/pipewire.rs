use serde_json::Value;

use super::{
    Availability, Bitstream, OutputKind, PortReading, ProfileRoute, Reading, Sink, SinkProfile,
    SinkReading,
};

pub struct PwCard {
    pub alsa_card: Option<u32>,
    pub bluez: bool,
    pub profile: SinkProfile,
    pub live: Vec<LiveOutput>,
}

pub struct LiveOutput {
    pub pcm: u32,
    pub profile: String,
}

impl PwCard {
    pub fn output_verdict(&self, pcm: Result<u32, String>) -> Option<Bitstream> {
        if let Some(why) = self.profile.blocks_passthrough() {
            return Some(Bitstream::Absent(why));
        }
        if !self.profile.route.digital() {
            return None;
        }
        let pcm = match pcm {
            Ok(pcm) => pcm,
            Err(why) => {
                return Some(Bitstream::Unread(format!(
                    "{why}, so profile {} cannot be matched to this output",
                    self.profile.name
                )));
            }
        };
        if self.live.is_empty() {
            return Some(Bitstream::Unread(format!(
                "pw-dump lists no sink node for profile {} of {}, so PCM device {pcm} cannot be matched",
                self.profile.name, self.profile.card
            )));
        }
        match self.live.iter().find(|o| o.pcm == pcm) {
            None => Some(Bitstream::Absent(format!(
                "profile {} of {} has no live sink on PCM device {pcm}, that output is off",
                self.profile.name, self.profile.card
            ))),
            Some(o) if o.profile.contains("stereo") => Some(Bitstream::Absent(format!(
                "output profile {} of {} on PCM device {pcm} is a stereo only digital route, a multichannel bitstream cannot pass",
                o.profile, self.profile.card
            ))),
            Some(_) => None,
        }
    }
}

pub struct PwGraph {
    pub cards: Vec<PwCard>,
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn number(value: &Value) -> Option<u32> {
    value
        .as_u64()
        .map(|n| n as u32)
        .or_else(|| value.as_str().and_then(|s| s.parse().ok()))
}

fn params<'a>(object: &'a Value, name: &str) -> &'a [Value] {
    object
        .pointer(&format!("/info/params/{name}"))
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
}

pub fn route_of(profile_name: &str) -> ProfileRoute {
    let name = profile_name.to_lowercase();
    if name == "off" {
        ProfileRoute::Off
    } else if name.contains("hdmi") {
        ProfileRoute::Hdmi
    } else if name.contains("iec958") {
        ProfileRoute::Spdif
    } else if name.contains("a2dp") {
        ProfileRoute::Bluetooth
    } else if name.contains("headset") || name.contains("hsp") || name.contains("hfp") {
        ProfileRoute::Headset
    } else if name.contains("analog") {
        ProfileRoute::Analog
    } else if name.contains("pro-audio") {
        ProfileRoute::ProAudio
    } else {
        ProfileRoute::Other(profile_name.to_string())
    }
}

fn ports_of(device: &Value) -> Vec<PortReading> {
    params(device, "EnumRoute")
        .iter()
        .filter(|r| text(r, "direction") == "Output")
        .map(|r| PortReading {
            name: text(r, "name").to_string(),
            description: text(r, "description").to_string(),
            availability: Availability::parse(text(r, "available")),
        })
        .collect()
}

fn live_outputs(objects: &[Value], device_id: u64) -> Vec<LiveOutput> {
    objects
        .iter()
        .filter(|o| text(&o["info"]["props"], "media.class") == "Audio/Sink")
        .filter(|o| o["info"]["props"]["device.id"].as_u64() == Some(device_id))
        .filter_map(|o| {
            let props = &o["info"]["props"];
            let tail = text(props, "api.alsa.path").rsplit([',', '=']).next()?;
            let pcm = tail.parse().ok()?;
            Some(LiveOutput {
                pcm,
                profile: text(props, "device.profile.name").to_string(),
            })
        })
        .collect()
}

fn codec_of(objects: &[Value], device_id: u64) -> Option<String> {
    objects
        .iter()
        .filter(|o| text(&o["info"]["props"], "media.class") == "Audio/Sink")
        .filter(|o| o["info"]["props"]["device.id"].as_u64() == Some(device_id))
        .find_map(|o| {
            let codec = text(&o["info"]["props"], "api.bluez5.codec");
            (!codec.is_empty()).then(|| codec.to_string())
        })
}

pub fn parse_dump(dump: &str) -> Result<PwGraph, String> {
    let objects: Vec<Value> =
        serde_json::from_str(dump).map_err(|e| format!("pw-dump output is not JSON: {e}"))?;
    let mut cards = Vec::new();
    for device in objects
        .iter()
        .filter(|o| text(o, "type") == "PipeWire:Interface:Device")
    {
        let props = &device["info"]["props"];
        if text(props, "media.class") != "Audio/Device" {
            continue;
        }
        let Some(active) = params(device, "Profile").first() else {
            continue;
        };
        let name = text(active, "name").to_string();
        let description = text(active, "description").to_string();
        let bluez = text(props, "device.api") == "bluez5";
        let id = device["id"].as_u64().unwrap_or_default();
        let card_name = [
            "device.description",
            "device.nick",
            "device.name",
            "alsa.card_name",
        ]
        .iter()
        .map(|k| text(props, k))
        .find(|s| !s.is_empty())
        .unwrap_or_default()
        .to_string();
        cards.push(PwCard {
            alsa_card: props.get("alsa.card").and_then(number),
            bluez,
            live: live_outputs(&objects, id),
            profile: SinkProfile {
                card: card_name,
                route: route_of(&name),
                name,
                description,
                ports: ports_of(device),
                codec: if bluez { codec_of(&objects, id) } else { None },
            },
        });
    }
    if cards.is_empty() {
        return Err("pw-dump lists no audio card".into());
    }
    Ok(PwGraph { cards })
}

#[cfg(target_os = "linux")]
pub fn dump_system(budget: Option<std::time::Duration>) -> Result<String, String> {
    dump_program("pw-dump", budget)
}

#[cfg(target_os = "linux")]
pub(super) fn dump_program(
    program: impl AsRef<std::ffi::OsStr>,
    budget: Option<std::time::Duration>,
) -> Result<String, String> {
    use std::io::Read;
    use std::process::{Command, Stdio};
    use std::time::Instant;

    let Some(budget) = budget else {
        return Err("no time budget given for the PipeWire read".into());
    };
    let started = Instant::now();
    let mut child = Command::new(program)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            format!("pw-dump is not runnable ({e}): PipeWire tools are not installed, profiles and Bluetooth sinks were not read")
        })?;
    let mut stdout = child.stdout.take().expect("stdout is piped");
    let mut stderr = child.stderr.take().expect("stderr is piped");
    let out_reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stdout.read_to_end(&mut bytes);
        bytes
    });
    let err_reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stderr.read_to_end(&mut bytes);
        bytes
    });
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() >= budget => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = out_reader.join();
                let _ = err_reader.join();
                return Err(format!(
                    "pw-dump did not answer within the {} ms budget (killed after {} ms), the PipeWire daemon is not responding, profiles and Bluetooth sinks were not read",
                    budget.as_millis(),
                    started.elapsed().as_millis()
                ));
            }
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(5).min(budget)),
            Err(e) => return Err(format!("pw-dump could not be waited on: {e}")),
        }
    };
    let stdout = out_reader.join().unwrap_or_default();
    let stderr = err_reader.join().unwrap_or_default();
    if !status.success() {
        return Err(format!(
            "pw-dump failed ({status}): {}, the PipeWire daemon is not running, profiles and Bluetooth sinks were not read",
            String::from_utf8_lossy(&stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&stdout).into_owned())
}

#[cfg(not(target_os = "linux"))]
pub fn dump_system(_budget: Option<std::time::Duration>) -> Result<String, String> {
    Err("pw-dump runs only on Linux".into())
}

pub fn bluetooth_sinks(graph: &PwGraph) -> Vec<SinkReading> {
    graph
        .cards
        .iter()
        .filter(|c| c.bluez)
        .map(|c| {
            let profile = c.profile.clone();
            let why = match (&profile.route, &profile.codec) {
                (ProfileRoute::Bluetooth, Some(codec)) => format!(
                    "A2DP profile {} negotiated {codec}, a lossy codec the host encodes from PCM, so no compressed bitstream reaches the headset",
                    profile.name
                ),
                (ProfileRoute::Bluetooth, None) => format!(
                    "A2DP profile {} has no negotiated codec yet, and A2DP re-encodes PCM so no compressed bitstream reaches the headset",
                    profile.name
                ),
                _ => profile
                    .blocks_passthrough()
                    .unwrap_or_else(|| format!("profile {} is not a bitstream route", profile.name)),
            };
            Reading::Read(Sink {
                name: profile.card.clone(),
                kind: OutputKind::Bluetooth,
                source: "pw-dump bluez5 card".into(),
                profile: Some(profile),
                bitstream: Bitstream::Absent(why),
            })
        })
        .collect()
}
