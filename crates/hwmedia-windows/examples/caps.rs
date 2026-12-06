fn main() {
    let backend = hwmedia::default_backend();
    for note in hwmedia_windows::probe_notes() {
        println!("note: {note}");
    }
    print!("{}", backend.capabilities().table());
}
