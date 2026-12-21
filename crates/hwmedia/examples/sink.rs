use std::path::Path;
use std::process::ExitCode;

use hwmedia::sink::{self, Eld, OutputKind, Sink, SinkReading};

const USAGE: &str = "usage: sink [--json] [--eld-proc FILE | --webos-dir DIR | --coreaudio-file FILE | --record-coreaudio]\n\
  no source: read the sink of this machine\n\
  --coreaudio-file FILE: read the default output of recorded CoreAudio property answers\n\
  --record-coreaudio: macOS only, print the live CoreAudio answers in the recorded format\n\
  --eld-proc FILE: parse a recorded /proc/asound/cardN/eld#C.D text\n\
  --webos-dir DIR: build the webOS reading from recorded getSoundOutput.json and getARCState.json\n\
exit codes: 0 read in full, 2 read with something unread, 3 not read, 1 bad usage\n";

enum Source {
    Machine,
    EldProc(String),
    WebosDir(String),
    CoreAudioFile(String),
    RecordCoreAudio,
}

fn from_coreaudio_file(file: &str) -> Result<SinkReading, String> {
    let api = sink::RecordedApi::parse(&read_text(Path::new(file))?)?;
    Ok(sink::coreaudio_read_default(&api))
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
    use hwmedia::webos::device::{SoundReading, parse_arc_state, parse_sound_output, sink_from};
    let dir = Path::new(dir);
    let output = read_text(&dir.join("getSoundOutput.json"))?;
    let arc = read_text(&dir.join("getARCState.json"))?;
    Ok(sink_from(&SoundReading {
        output: parse_sound_output(&output).map_err(|e| e.to_string()),
        arc: parse_arc_state(&arc).map_err(|e| e.to_string()),
    }))
}

#[cfg(not(all(target_os = "linux", feature = "webos")))]
fn from_webos_dir(_: &str) -> Result<SinkReading, String> {
    Err("this build has no webOS support".into())
}

fn parse(args: &[String]) -> Result<(Source, bool), String> {
    let mut source = Source::Machine;
    let mut json = false;
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--json" => json = true,
            "--eld-proc" => {
                source = Source::EldProc(it.next().ok_or("--eld-proc needs a file")?.clone())
            }
            "--webos-dir" => {
                source = Source::WebosDir(it.next().ok_or("--webos-dir needs a directory")?.clone())
            }
            "--record-coreaudio" => source = Source::RecordCoreAudio,
            "--coreaudio-file" => {
                source =
                    Source::CoreAudioFile(it.next().ok_or("--coreaudio-file needs a file")?.clone())
            }
            other => return Err(format!("unknown argument {other}")),
        }
    }
    Ok((source, json))
}

fn main() -> ExitCode {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (source, json) = match parse(&args) {
        Ok(parsed) => parsed,
        Err(why) => {
            eprintln!("{why}\n{USAGE}");
            return ExitCode::from(1);
        }
    };
    let reading = match source {
        Source::Machine => Ok(sink::read()),
        Source::EldProc(file) => from_eld_proc(&file),
        Source::WebosDir(dir) => from_webos_dir(&dir),
        Source::CoreAudioFile(file) => from_coreaudio_file(&file),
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
    let reading = match reading {
        Ok(reading) => reading,
        Err(why) => {
            log::error!("{why}");
            eprintln!("{why}");
            return ExitCode::from(1);
        }
    };
    if json {
        println!("{}", sink::json(&reading));
    } else {
        print!("{}", sink::text(&reading));
    }
    match (&reading, sink::fully_read(&reading)) {
        (hwmedia::sink::Reading::Unread(_), _) => ExitCode::from(3),
        (_, false) => ExitCode::from(2),
        (_, true) => ExitCode::SUCCESS,
    }
}
