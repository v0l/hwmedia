use hwmedia_core::Backend;

fn main() {
    let backend = hwmedia_linux::VaapiBackend::probe();
    println!("{}", backend.status());
    print!("{}", backend.capabilities().table());
}
