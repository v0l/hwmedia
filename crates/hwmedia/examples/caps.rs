fn main() {
    let backend = hwmedia::default_backend();
    print!("{}", backend.capabilities().table());
}
