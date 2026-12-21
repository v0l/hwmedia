use std::collections::BTreeMap;

use super::android::{AudioSystem, Output, Profile};

#[derive(Default)]
pub struct Recorded {
    api: Option<i32>,
    outputs: Vec<Output>,
    routed: Vec<i32>,
    direct: Vec<Profile>,
    probe: Vec<(i32, u32, i32)>,
    no_java_vm: Option<String>,
}

fn names() -> BTreeMap<&'static str, i32> {
    let mut map = BTreeMap::new();
    for (_, name, value) in super::android_table::SDK_CONSTANTS {
        map.insert(name, value);
    }
    map
}

fn number(names: &BTreeMap<&'static str, i32>, token: &str) -> Result<i32, String> {
    names.get(token).copied().map(Ok).unwrap_or_else(|| {
        token
            .parse::<i32>()
            .map_err(|_| format!("unknown value {token}"))
    })
}

fn list(names: &BTreeMap<&'static str, i32>, token: &str) -> Result<Vec<i32>, String> {
    if token == "-" {
        return Ok(Vec::new());
    }
    token.split(',').map(|t| number(names, t)).collect()
}

fn parse_profile(names: &BTreeMap<&'static str, i32>, fields: &[&str]) -> Result<Profile, String> {
    if fields.len() != 5 {
        return Err("a profile is: ENCODING RATES MASKS INDEX_MASKS ENCAPSULATION".into());
    }
    Ok(Profile {
        encoding: number(names, fields[0])?,
        sample_rates: list(names, fields[1])?
            .into_iter()
            .map(|r| r as u32)
            .collect(),
        channel_masks: list(names, fields[2])?,
        channel_index_masks: list(names, fields[3])?,
        encapsulation: number(names, fields[4])?,
    })
}

impl Recorded {
    pub fn parse(text: &str) -> Result<Recorded, String> {
        let names = names();
        let mut out = Recorded::default();
        for (n, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let fields: Vec<&str> = line.split_whitespace().collect();
            let fail = |why: String| format!("line {}: {why}", n + 1);
            match fields[0] {
                "api" => out.api = Some(number(&names, fields[1]).map_err(fail)?),
                "no_java_vm" => out.no_java_vm = Some(fields[1..].join(" ")),
                "output" => {
                    if fields.len() < 4 {
                        return Err(fail("output is: ID TYPE NAME".into()));
                    }
                    out.outputs.push(Output {
                        id: number(&names, fields[1]).map_err(fail)?,
                        device_type: number(&names, fields[2]).map_err(fail)?,
                        name: fields[3..].join(" "),
                        profiles: Vec::new(),
                    });
                }
                "profile" => {
                    let profile = parse_profile(&names, &fields[1..]).map_err(fail)?;
                    out.outputs
                        .last_mut()
                        .ok_or_else(|| fail("profile before any output".into()))?
                        .profiles
                        .push(profile);
                }
                "routed" => {
                    for id in &fields[1..] {
                        out.routed.push(number(&names, id).map_err(fail)?);
                    }
                }
                "direct" => out
                    .direct
                    .push(parse_profile(&names, &fields[1..]).map_err(fail)?),
                "probe" => {
                    if fields.len() != 4 {
                        return Err(fail("probe is: ENCODING RATE MASK".into()));
                    }
                    out.probe.push((
                        number(&names, fields[1]).map_err(fail)?,
                        number(&names, fields[2]).map_err(fail)? as u32,
                        number(&names, fields[3]).map_err(fail)?,
                    ));
                }
                other => return Err(fail(format!("unknown record {other}"))),
            }
        }
        Ok(out)
    }
}

impl AudioSystem for Recorded {
    fn api_level(&self) -> Result<i32, String> {
        if let Some(why) = &self.no_java_vm {
            return Err(why.clone());
        }
        self.api
            .ok_or_else(|| "the recording has no api line".into())
    }

    fn outputs(&self) -> Result<Vec<Output>, String> {
        Ok(self.outputs.clone())
    }

    fn routed_output_ids(&self) -> Result<Vec<i32>, String> {
        Ok(self.routed.clone())
    }

    fn direct_profiles(&self) -> Result<Vec<Profile>, String> {
        Ok(self.direct.clone())
    }

    fn direct_playback_supported(
        &self,
        encoding: i32,
        sample_rate: u32,
        channel_mask: i32,
    ) -> Result<bool, String> {
        Ok(self.probe.contains(&(encoding, sample_rate, channel_mask)))
    }
}

fn profile_line(prefix: &str, p: &Profile) -> String {
    let list = |v: &[i32]| {
        if v.is_empty() {
            "-".to_string()
        } else {
            v.iter().map(i32::to_string).collect::<Vec<_>>().join(",")
        }
    };
    let rates: Vec<i32> = p.sample_rates.iter().map(|r| *r as i32).collect();
    format!(
        "{prefix} {} {} {} {} {}",
        p.encoding,
        list(&rates),
        list(&p.channel_masks),
        list(&p.channel_index_masks),
        p.encapsulation
    )
}

pub fn record(system: &dyn AudioSystem) -> Result<String, String> {
    let api = system.api_level()?;
    let mut out = format!("api {api}\n");
    for output in system.outputs()? {
        out.push_str(&format!(
            "output {} {} {}\n",
            output.id, output.device_type, output.name
        ));
        for p in &output.profiles {
            out.push_str(&profile_line("profile", p));
            out.push('\n');
        }
    }
    if api >= super::android::DIRECT_PROFILES_API {
        let routed: Vec<String> = system
            .routed_output_ids()?
            .iter()
            .map(i32::to_string)
            .collect();
        out.push_str(&format!("routed {}\n", routed.join(" ")));
        for p in system.direct_profiles()? {
            out.push_str(&profile_line("direct", &p));
            out.push('\n');
        }
    }
    if api >= super::android::DIRECT_PLAYBACK_API {
        for encoding in super::android_table::ENCODINGS {
            for &rate in super::eld::sad_rates_hz() {
                for mask in super::android_table::PROBE_CHANNEL_MASKS {
                    if system.direct_playback_supported(encoding.code, rate, mask)? {
                        out.push_str(&format!("probe {} {rate} {mask}\n", encoding.code));
                    }
                }
            }
        }
    }
    Ok(out)
}
