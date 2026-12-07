fn main() {
    let backend = hwmedia::windows::backend();
    for note in hwmedia::windows::probe_notes() {
        println!("note: {note}");
    }
    print!("{}", backend.capabilities().table());
}
