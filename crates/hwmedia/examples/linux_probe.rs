#[cfg(target_os = "linux")]
#[path = "../tests/support/codec_cli.rs"]
mod codec_cli;

#[cfg(target_os = "linux")]
fn main() {
    let backend = hwmedia::VaapiBackend::probe();
    codec_cli::main("linux_probe", backend.status(), &backend);
}

#[cfg(not(target_os = "linux"))]
fn main() {}
