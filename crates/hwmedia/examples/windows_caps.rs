#[cfg(target_os = "windows")]
#[path = "../tests/support/codec_cli.rs"]
mod codec_cli;

#[cfg(target_os = "windows")]
fn main() {
    let backend = hwmedia::windows::backend();
    let notes: Vec<String> = hwmedia::windows::probe_notes()
        .iter()
        .map(|note| format!("note: {note}"))
        .collect();
    codec_cli::main("windows_caps", notes.join("\n"), &*backend);
}

#[cfg(not(target_os = "windows"))]
fn main() {}
