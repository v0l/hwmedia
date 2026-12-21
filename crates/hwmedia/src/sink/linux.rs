use std::path::{Path, PathBuf};

use super::{Bitstream, Eld, OutputKind, Reading, Sink, SinkReading};

pub const ASOUND_DIR: &str = "/proc/asound";
pub const DRM_DIR: &str = "/sys/class/drm";

const CODEC_PCM_ONLY: [&str; 2] = ["PCM", "FLOAT32"];
const SPDIF_NAME_MARKS: [&str; 4] = ["digital", "s/pdif", "spdif", "iec958"];

pub struct LinuxPaths<'a> {
    pub asound: &'a Path,
    pub drm: &'a Path,
}

struct Card {
    index: u32,
    driver: String,
    name: String,
    dir: PathBuf,
}

struct PcmLine {
    card: u32,
    device: u32,
    name: String,
    playback: bool,
}

struct CodecOut {
    name: String,
    device: u32,
    spdif: bool,
    formats: Vec<String>,
    iec958_controls: bool,
}

pub fn read_all(paths: &LinuxPaths) -> Vec<SinkReading> {
    read_all_with(paths, None)
}

pub fn read_all_with(
    paths: &LinuxPaths,
    pipewire: Option<Result<String, String>>,
) -> Vec<SinkReading> {
    #[cfg(feature = "pipewire")]
    {
        let graph = match pipewire {
            None => None,
            Some(Ok(dump)) => Some(super::pipewire::parse_dump(&dump)),
            Some(Err(why)) => Some(Err(why)),
        };
        let mut out = read_alsa(paths, graph.as_ref().and_then(|g| g.as_ref().ok()));
        match graph {
            None => {}
            Some(Ok(graph)) => out.extend(super::pipewire::bluetooth_sinks(&graph)),
            Some(Err(why)) => out.push(Reading::Unread(why)),
        }
        out
    }
    #[cfg(not(feature = "pipewire"))]
    {
        let mut out = read_alsa(paths, None);
        if pipewire.is_some() {
            out.push(Reading::Unread(
                "this build has no pipewire feature, card profiles and Bluetooth sinks were not read"
                    .into(),
            ));
        }
        out
    }
}

#[cfg(feature = "pipewire")]
type Graph = super::pipewire::PwGraph;
#[cfg(not(feature = "pipewire"))]
type Graph = std::convert::Infallible;

#[cfg(feature = "pipewire")]
fn pin_of(eld_file: &Path) -> Option<(u32, u32)> {
    let text = std::fs::read_to_string(eld_file).ok()?;
    let field = |key: &str| {
        let value = text
            .lines()
            .find_map(|l| l.strip_prefix(key))?
            .trim()
            .trim_start_matches("0x");
        u32::from_str_radix(value, 16).ok()
    };
    Some((field("codec_pin_nid")?, field("codec_dev_id").unwrap_or(0)))
}

#[cfg(feature = "pipewire")]
fn hdmi_pcm_of(card: &Card, pcm: &[PcmLine], source: &str) -> Result<u32, String> {
    let eld = Path::new(source.split(" and ").next().unwrap_or(source));
    let (pin, dev) =
        pin_of(eld).ok_or_else(|| format!("{} has no codec_pin_nid", eld.display()))?;
    let all: Vec<(u32, u32)> = files_with_prefix(&card.dir, "eld#")
        .iter()
        .filter_map(|p| pin_of(p))
        .collect();
    if all.iter().any(|(p, d)| *p == pin && *d > dev) {
        return Err(format!(
            "{} is dev {dev} of pin {pin:#x}, a multi stream port with no PCM device of its own",
            eld.display()
        ));
    }
    let mut pins: Vec<u32> = all.iter().map(|(p, _)| *p).collect();
    pins.sort_unstable();
    pins.dedup();
    let rank = pins.iter().position(|p| *p == pin).unwrap_or_default();
    let wanted = format!("HDMI {rank}");
    pcm.iter()
        .find(|p| p.card == card.index && p.playback && p.name == wanted)
        .map(|p| p.device)
        .ok_or_else(|| {
            format!(
                "{} is pin {pin:#x}, number {rank} of the card, and /proc/asound/pcm has no playback PCM named {wanted}",
                eld.display()
            )
        })
}

fn with_profile(
    card: &Card,
    pcm_lines: &[PcmLine],
    graph: Option<&Graph>,
    readings: Vec<SinkReading>,
) -> Vec<SinkReading> {
    #[cfg(feature = "pipewire")]
    {
        let Some(pw) = graph.and_then(|g| g.cards.iter().find(|c| c.alsa_card == Some(card.index)))
        else {
            return readings;
        };
        readings
            .into_iter()
            .map(|reading| match reading {
                Reading::Read(mut sink)
                    if matches!(sink.kind, OutputKind::Hdmi | OutputKind::Spdif) =>
                {
                    let pcm = hdmi_pcm_of(card, pcm_lines, &sink.source);
                    if let Some(bitstream) = pw.output_verdict(pcm) {
                        sink.bitstream = bitstream;
                    }
                    sink.profile = Some(pw.profile.clone());
                    Reading::Read(sink)
                }
                other => other,
            })
            .collect()
    }
    #[cfg(not(feature = "pipewire"))]
    {
        let _ = (card, pcm_lines, graph);
        readings
    }
}

fn read_alsa(paths: &LinuxPaths, graph: Option<&Graph>) -> Vec<SinkReading> {
    let cards = match read_cards(paths.asound) {
        Ok(cards) => cards,
        Err(why) => return vec![Reading::Unread(why)],
    };
    let pcm = std::fs::read_to_string(paths.asound.join("pcm")).unwrap_or_default();
    let pcm = parse_pcm(&pcm);
    let edids = drm_edids(paths.drm);
    let mut out: Vec<SinkReading> = cards
        .iter()
        .flat_map(|c| with_profile(c, &pcm, graph, card_outputs(c, &pcm, &edids)))
        .collect();
    if out.is_empty() {
        out.push(Reading::Unread(format!(
            "{} lists no sound card with an output",
            paths.asound.display()
        )));
    }
    out
}

pub fn best(readings: Vec<SinkReading>) -> SinkReading {
    let rank = |r: &SinkReading| match r {
        Reading::Read(Sink {
            bitstream: Bitstream::Listed(_),
            ..
        }) => 0,
        Reading::Read(_) => 1,
        Reading::Unread(_) => 2,
    };
    let mut readings = readings;
    readings.sort_by_key(rank);
    readings
        .into_iter()
        .next()
        .unwrap_or_else(|| Reading::Unread("no output was read".into()))
}

fn read_cards(asound: &Path) -> Result<Vec<Card>, String> {
    let text = std::fs::read_to_string(asound.join("cards")).map_err(|e| {
        format!(
            "{}/cards is not readable ({e}): no ALSA here, as in a container, on Android or with another sound system",
            asound.display()
        )
    })?;
    let mut cards = Vec::new();
    for line in text.lines() {
        let Some((head, rest)) = line.split_once("]:") else {
            continue;
        };
        let Some((index, _id)) = head.split_once('[') else {
            continue;
        };
        let Ok(index) = index.trim().parse::<u32>() else {
            continue;
        };
        let (driver, name) = rest.split_once(" - ").unwrap_or(("", rest));
        cards.push(Card {
            index,
            driver: driver.trim().to_string(),
            name: name.trim().to_string(),
            dir: asound.join(format!("card{index}")),
        });
    }
    if cards.is_empty() {
        return Err(format!("{}/cards lists no sound card", asound.display()));
    }
    Ok(cards)
}

fn parse_pcm(text: &str) -> Vec<PcmLine> {
    text.lines()
        .filter_map(|line| {
            let (id, rest) = line.split_once(": ")?;
            let (card, device) = id.split_once('-')?;
            Some(PcmLine {
                card: card.parse().ok()?,
                device: device.parse().ok()?,
                name: rest.split(" : ").next()?.trim().to_string(),
                playback: line.contains("playback"),
            })
        })
        .collect()
}

fn files_with_prefix(dir: &Path, prefix: &str) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with(prefix))
        })
        .collect();
    files.sort_by_key(|p| (p.as_os_str().len(), p.clone()));
    files
}

fn drm_edids(drm: &Path) -> Vec<(PathBuf, Eld)> {
    let Ok(entries) = std::fs::read_dir(drm) else {
        return Vec::new();
    };
    let mut found: Vec<(PathBuf, Eld)> = entries
        .flatten()
        .filter_map(|e| {
            let path = e.path().join("edid");
            let bytes = std::fs::read(&path).ok()?;
            Some((path, Eld::from_edid(&bytes)?))
        })
        .collect();
    found.sort_by(|a, b| a.0.cmp(&b.0));
    found
}

fn card_outputs(card: &Card, pcm: &[PcmLine], edids: &[(PathBuf, Eld)]) -> Vec<SinkReading> {
    if card.dir.join("usbid").exists() || card.dir.join("usbbus").exists() {
        return vec![usb_output(card)];
    }
    let mut out = hdmi_outputs(card, edids);
    for codec in files_with_prefix(&card.dir, "codec#") {
        out.extend(codec_outputs(card, &codec));
    }
    if out.is_empty() {
        out.extend(pcm_outputs(card, pcm));
    }
    out
}

fn hdmi_outputs(card: &Card, edids: &[(PathBuf, Eld)]) -> Vec<SinkReading> {
    let mut out = Vec::new();
    let mut idle = 0usize;
    let files = files_with_prefix(&card.dir, "eld#");
    let ports = files.len();
    for path in files {
        let label = path.file_name().unwrap_or_default().to_string_lossy();
        let Ok(text) = std::fs::read_to_string(&path) else {
            out.push(Reading::Unread(format!(
                "{} is not readable",
                path.display()
            )));
            continue;
        };
        let eld = Eld::parse_proc_text(&text);
        if eld.connected {
            let name = format!("{} {label} {}", card.name, eld.monitor_name);
            let (eld, source) = match edids
                .iter()
                .find(|(_, e)| !e.monitor_name.is_empty() && e.monitor_name == eld.monitor_name)
            {
                Some((edid_path, edid)) => (
                    edid.clone(),
                    format!("{} and {}", path.display(), edid_path.display()),
                ),
                None => (eld, path.display().to_string()),
            };
            out.push(Sink::from_eld(OutputKind::Hdmi, name.trim(), &source, &eld));
        } else if Eld::proc_monitor_present(&text) == Some(true) {
            out.push(Reading::Unread(format!(
                "{}: a monitor is present but the ELD is not valid, so it lists no audio",
                path.display()
            )));
        } else {
            idle += 1;
        }
    }
    if idle > 0 {
        out.push(Reading::Unread(format!(
            "{}: {idle} of {ports} HDMI ports have no monitor with audio (monitor_present 0)",
            card.dir.display()
        )));
    }
    out
}

fn quoted<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let at = line.find(&format!("{key}=\""))? + key.len() + 2;
    let rest = &line[at..];
    Some(&rest[..rest.find('"')?])
}

fn codec_outs(codec_text: &str) -> Vec<CodecOut> {
    let mut outs: Vec<CodecOut> = Vec::new();
    for node in codec_text.split("\nNode ") {
        let header = node.lines().next().unwrap_or_default();
        if !header.contains("[Audio Output]") {
            continue;
        }
        let Some(device_line) = node.lines().find(|l| l.trim_start().starts_with("Device:")) else {
            continue;
        };
        let kind = quoted(device_line, "type").unwrap_or_default();
        let Some(device) = device_line
            .rsplit("device=")
            .next()
            .and_then(|d| d.trim().parse::<u32>().ok())
        else {
            continue;
        };
        if kind != "SPDIF" && kind != "Audio" {
            continue;
        }
        if outs.iter().any(|o| o.device == device) {
            continue;
        }
        let formats = node
            .lines()
            .find(|l| l.trim_start().starts_with("formats ["))
            .and_then(|l| l.split_once("]:"))
            .map(|(_, f)| f.split_whitespace().map(str::to_string).collect())
            .unwrap_or_default();
        outs.push(CodecOut {
            name: quoted(device_line, "name").unwrap_or_default().to_string(),
            device,
            spdif: kind == "SPDIF",
            formats,
            iec958_controls: node.contains("name=\"IEC958 Playback"),
        });
    }
    outs
}

fn codec_outputs(card: &Card, codec: &Path) -> Vec<SinkReading> {
    let Ok(text) = std::fs::read_to_string(codec) else {
        return vec![Reading::Unread(format!(
            "{} is not readable",
            codec.display()
        ))];
    };
    codec_outs(&text)
        .into_iter()
        .map(|o| {
            let source = if o.iec958_controls {
                format!("{} with its IEC958 controls", codec.display())
            } else {
                codec.display().to_string()
            };
            let extra: Vec<&String> = o
                .formats
                .iter()
                .filter(|f| !CODEC_PCM_ONLY.contains(&f.as_str()))
                .collect();
            let bitstream = match (o.spdif, extra.is_empty()) {
                (false, true) => Bitstream::Absent(format!(
                    "the analogue converter lists {} only",
                    o.formats.join(" ")
                )),
                (false, false) => Bitstream::Absent(format!(
                    "the analogue output drives speakers or headphones, the converter formats {extra:?} do not reach a decoder"
                )),
                (true, true) => Bitstream::Absent(format!(
                    "the S/PDIF converter lists {} only",
                    o.formats.join(" ")
                )),
                (true, false) => Bitstream::Unread(format!(
                    "the S/PDIF converter takes {extra:?} but a digital receiver does not report what it decodes"
                )),
            };
            Reading::Read(Sink {
                name: format!("{} {}", card.name, o.name),
                kind: if o.spdif {
                    OutputKind::Spdif
                } else {
                    OutputKind::Speakers
                },
                source,
                profile: None,
                bitstream,
            })
        })
        .collect()
}

fn pcm_outputs(card: &Card, pcm: &[PcmLine]) -> Vec<SinkReading> {
    let lines: Vec<&PcmLine> = pcm
        .iter()
        .filter(|p| p.card == card.index && p.playback)
        .collect();
    if lines.is_empty() {
        return vec![Reading::Unread(format!(
            "card {} ({}, driver {}) has no playback PCM in /proc/asound/pcm",
            card.index, card.name, card.driver
        ))];
    }
    lines
        .into_iter()
        .map(|p| {
            let lower = p.name.to_lowercase();
            if SPDIF_NAME_MARKS.iter().any(|m| lower.contains(m)) {
                Reading::Read(Sink {
                    name: format!("{} {}", card.name, p.name),
                    kind: OutputKind::Spdif,
                    source: format!("/proc/asound/pcm hw:{},{}", p.card, p.device),
                    profile: None,
                    bitstream: Bitstream::Unread(
                        "the PCM name marks S/PDIF and the driver does not list what the receiver accepts"
                            .into(),
                    ),
                })
            } else {
                Reading::Unread(format!(
                    "card {} ({}, driver {}) PCM {} is not an HDMI, S/PDIF or USB output the reader knows",
                    card.index, card.name, card.driver, p.name
                ))
            }
        })
        .collect()
}

fn usb_output(card: &Card) -> SinkReading {
    let id = std::fs::read_to_string(card.dir.join("usbid"))
        .map(|t| t.trim().to_string())
        .unwrap_or_default();
    let stream = card.dir.join("stream0");
    let source = format!("{} usb {id}", stream.display());
    let name = format!(
        "{} (usb {id})",
        card.name.lines().next().unwrap_or_default()
    );
    let bitstream = match std::fs::read_to_string(&stream) {
        Err(e) => Bitstream::Unread(format!("{} is not readable: {e}", stream.display())),
        Ok(text) => {
            let playback = text
                .split("Playback:")
                .nth(1)
                .map(|t| t.split("Capture:").next().unwrap_or(t))
                .unwrap_or_default();
            if playback.is_empty() {
                Bitstream::Unread("stream0 has no playback section".into())
            } else if playback.contains("IEC958_SUBFRAME") || playback.contains("AC3") {
                Bitstream::Unread(
                    "the USB interface takes non-audio frames but does not say which codecs the sink decodes"
                        .into(),
                )
            } else {
                Bitstream::Absent("the USB interface lists linear PCM formats only".into())
            }
        }
    };
    Reading::Read(Sink {
        name,
        kind: OutputKind::Usb,
        source,
        profile: None,
        bitstream,
    })
}
