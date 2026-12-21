use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use hwmedia::sink::{self, Eld, LinuxPaths, OutputKind, Sink, SinkReading};

const USAGE: &str = "usage: sink [--json] [--pw-budget-ms N] [--eld-proc FILE | --webos-dir DIR | --asound DIR [--drm DIR] [--pw-dump FILE] | --coreaudio-file FILE | --record-coreaudio | --wasapi-file FILE | --record-wasapi]\n\
  no source: read every output of this machine (--pw-budget-ms N: how long pw-dump may run, without it pw-dump is not run)\n\
  --coreaudio-file FILE: read the default output of recorded CoreAudio property answers\n\
  --wasapi-file FILE: read every endpoint of recorded WASAPI answers (tests/fixtures/sink/windows_*.wasapi)\n\
  --record-wasapi: Windows only, print the live endpoint answers in the recorded format (queries only, no stream is opened)\n\
  --record-coreaudio: macOS only, print the live CoreAudio answers in the recorded format\n\
  --eld-proc FILE: parse a recorded /proc/asound/cardN/eld#C.D text\n\
  --android-recording FILE: read every output of a recorded Android audio system (tests/fixtures/sink/android_*.txt)
  --webos-dir DIR: build the webOS reading from recorded getSoundOutput.json and getARCState.json\n\
  --asound DIR: read a recorded copy of /proc/asound (and --drm DIR for a copy of /sys/class/drm, --pw-dump FILE for a recorded pw-dump)\n\
exit codes: 0 all read in full, 2 read with something unread, 3 nothing read, 1 bad usage\n";

enum Source {
    Machine,
    EldProc(String),
    AndroidRecording(String),
    WebosDir(String),
    Asound(String, Option<String>, Option<String>),
    CoreAudioFile(String),
    WasapiFile(String),
    RecordWasapi,
    RecordCoreAudio,
}

fn from_coreaudio_file(file: &str) -> Result<SinkReading, String> {
    let api = sink::RecordedApi::parse(&read_text(Path::new(file))?)?;
    Ok(sink::coreaudio_read_default(&api))
}

#[cfg(windows)]
fn record_wasapi() -> Result<(), String> {
    print!("{}", sink::wasapi_record(&sink::SystemWasapi));
    Ok(())
}

#[cfg(not(windows))]
fn record_wasapi() -> Result<(), String> {
    Err("recording WASAPI needs Windows".into())
}

fn from_wasapi_file(file: &str) -> Result<Vec<SinkReading>, String> {
    let api = sink::RecordedWasapi::parse(&read_text(Path::new(file))?)?;
    Ok(sink::wasapi_read_all(&api))
}

#[cfg(target_os = "macos")]
fn record_coreaudio() -> Result<(), String> {
    print!("{}", sink::coreaudio_record(&sink::HalApi));
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn record_coreaudio() -> Result<(), String> {
    Err("recording CoreAudio needs macOS".into())
}

fn read_text(path: &Path) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))
}

fn from_eld_proc(file: &str) -> Result<SinkReading, String> {
    let text = read_text(Path::new(file))?;
    let eld = Eld::parse_proc_text(&text);
    Ok(Sink::from_eld(
        OutputKind::Hdmi,
        file,
        "recorded ELD proc text",
        &eld,
    ))
}

#[cfg(all(target_os = "linux", feature = "webos"))]
fn from_webos_dir(dir: &str) -> Result<SinkReading, String> {
    use hwmedia::webos::device::{parse_arc_state, parse_sound_output, sink_from, SoundReading};
    let dir = Path::new(dir);
    let output = read_text(&dir.join("getSoundOutput.json"))?;
    let arc = read_text(&dir.join("getARCState.json"))?;
    Ok(sink_from(&SoundReading {
        output: parse_sound_output(&output).map_err(|e| e.to_string()),
        arc: parse_arc_state(&arc).map_err(|e| e.to_string()),
        route: None,
    }))
}

#[cfg(not(all(target_os = "linux", feature = "webos")))]
fn from_webos_dir(_: &str) -> Result<SinkReading, String> {
    Err("this build has no webOS support".into())
}

fn from_android_recording(file: &str) -> Result<Vec<SinkReading>, String> {
    let recording = sink::android_recorded::Recorded::parse(&read_text(Path::new(file))?)?;
    Ok(sink::android::read_all(&recording))
}

fn parse(args: &[String]) -> Result<(Source, bool, Option<Duration>), String> {
    let mut source = Source::Machine;
    let mut json = false;
    let mut budget = None;
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--json" => json = true,
            "--pw-budget-ms" => {
                let ms: u64 = it
                    .next()
                    .ok_or("--pw-budget-ms needs a number")?
                    .parse()
                    .map_err(|e| format!("--pw-budget-ms: {e}"))?;
                budget = Some(Duration::from_millis(ms));
            }
            "--eld-proc" => {
                source = Source::EldProc(it.next().ok_or("--eld-proc needs a file")?.clone())
            }
            "--android-recording" => {
                source = Source::AndroidRecording(
                    it.next().ok_or("--android-recording needs a file")?.clone(),
                )
            }
            "--webos-dir" => {
                source = Source::WebosDir(it.next().ok_or("--webos-dir needs a directory")?.clone())
            }
            "--asound" => {
                let dir = it.next().ok_or("--asound needs a directory")?.clone();
                let (drm, pw) = match source {
                    Source::Asound(_, drm, pw) => (drm, pw),
                    _ => (None, None),
                };
                source = Source::Asound(dir, drm, pw);
            }
            "--drm" => {
                let dir = it.next().ok_or("--drm needs a directory")?.clone();
                source = match source {
                    Source::Asound(asound, _, pw) => Source::Asound(asound, Some(dir), pw),
                    _ => return Err("--drm goes after --asound".into()),
                };
            }
            "--pw-dump" => {
                let file = it.next().ok_or("--pw-dump needs a file")?.clone();
                source = match source {
                    Source::Asound(asound, drm, _) => Source::Asound(asound, drm, Some(file)),
                    _ => return Err("--pw-dump goes after --asound".into()),
                };
            }
            "--record-coreaudio" => source = Source::RecordCoreAudio,
            "--record-wasapi" => source = Source::RecordWasapi,
            "--wasapi-file" => {
                source = Source::WasapiFile(it.next().ok_or("--wasapi-file needs a file")?.clone())
            }
            "--coreaudio-file" => {
                source =
                    Source::CoreAudioFile(it.next().ok_or("--coreaudio-file needs a file")?.clone())
            }
            other => return Err(format!("unknown argument {other}")),
        }
    }
    Ok((source, json, budget))
}

fn main() -> ExitCode {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (source, json, budget) = match parse(&args) {
        Ok(parsed) => parsed,
        Err(why) => {
            eprintln!("{why}\n{USAGE}");
            return ExitCode::from(1);
        }
    };
    let readings = match source {
        Source::Machine => {
            match budget {
                Some(b) => eprintln!("pipewire budget: {} ms", b.as_millis()),
                None => eprintln!("pipewire budget: none given, pw-dump is not run"),
            }
            Ok(sink::read_all_within(budget))
        }
        Source::EldProc(file) => from_eld_proc(&file).map(|r| vec![r]),
        Source::AndroidRecording(file) => from_android_recording(&file),
        Source::WebosDir(dir) => from_webos_dir(&dir).map(|r| vec![r]),
        Source::Asound(asound, drm, pw) => {
            let drm = drm.unwrap_or_else(|| "/nonexistent-drm".into());
            let dump = pw.map(|file| read_text(Path::new(&file)));
            Ok(sink::read_asound_with(
                &LinuxPaths {
                    asound: Path::new(&asound),
                    drm: Path::new(&drm),
                },
                dump,
            ))
        }
        Source::CoreAudioFile(file) => from_coreaudio_file(&file).map(|r| vec![r]),
        Source::WasapiFile(file) => from_wasapi_file(&file),
        Source::RecordWasapi => {
            return match record_wasapi() {
                Ok(()) => ExitCode::SUCCESS,
                Err(why) => {
                    eprintln!("{why}");
                    ExitCode::from(1)
                }
            };
        }
        Source::RecordCoreAudio => {
            return match record_coreaudio() {
                Ok(()) => ExitCode::SUCCESS,
                Err(why) => {
                    eprintln!("{why}");
                    ExitCode::from(1)
                }
            };
        }
    };
    let readings = match readings {
        Ok(readings) => readings,
        Err(why) => {
            log::error!("{why}");
            eprintln!("{why}");
            return ExitCode::from(1);
        }
    };
    if json {
        let items: Vec<String> = readings.iter().map(sink::json).collect();
        println!("[{}]", items.join(","));
    } else {
        for reading in &readings {
            print!("{}", sink::text(reading));
        }
    }
    let read_any = readings.iter().any(|r| r.read().is_some());
    let all_full = readings.iter().all(sink::fully_read);
    if !read_any {
        ExitCode::from(3)
    } else if !all_full {
        ExitCode::from(2)
    } else {
        ExitCode::SUCCESS
    }
}
