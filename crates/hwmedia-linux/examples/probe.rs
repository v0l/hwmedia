#[cfg(target_os = "linux")]
fn main() {
    use hwmedia_core::Backend;

    let backend = hwmedia_linux::VaapiBackend::probe();
    println!("{}", backend.status());
    print!("{}", backend.capabilities().table());
}

#[cfg(not(target_os = "linux"))]
fn main() {}
