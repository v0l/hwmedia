#[cfg(target_os = "linux")]
fn main() {
    use hwmedia::Backend;

    let backend = hwmedia::VaapiBackend::probe();
    println!("{}", backend.status());
    print!("{}", backend.capabilities().table());
}

#[cfg(not(target_os = "linux"))]
fn main() {}
