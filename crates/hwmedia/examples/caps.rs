fn main() {
    let backend = hwmedia::backend();
    print!("{}", backend.capabilities().table());
}
