#[cfg(target_os = "linux")]
mod run {
    use std::ffi::{c_char, c_int, c_ulong, c_void, CString};

    extern "C" {
        fn open(path: *const c_char, flags: c_int, ...) -> c_int;
        fn close(fd: c_int) -> c_int;
        fn ioctl(fd: c_int, request: c_ulong, arg: *mut c_void) -> c_int;
        fn __errno_location() -> *mut c_int;
    }

    const O_RDWR: c_int = 2;
    const O_NONBLOCK: c_int = 0o4000;
    const VIDIOC_QUERYCAP: c_ulong = 0x8068_5600;
    const VIDIOC_ENUM_FMT: c_ulong = 0xc040_5602;

    #[repr(C)]
    struct Capability {
        driver: [u8; 16],
        card: [u8; 32],
        bus_info: [u8; 32],
        version: u32,
        capabilities: u32,
        device_caps: u32,
        reserved: [u32; 3],
    }

    #[repr(C)]
    struct FmtDesc {
        index: u32,
        kind: u32,
        flags: u32,
        description: [u8; 32],
        pixelformat: u32,
        mbus_code: u32,
        reserved: [u32; 3],
    }

    fn text(bytes: &[u8]) -> String {
        let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
        String::from_utf8_lossy(&bytes[..end]).into_owned()
    }

    fn fourcc(v: u32) -> String {
        v.to_le_bytes()
            .iter()
            .map(|b| {
                if b.is_ascii_graphic() {
                    *b as char
                } else {
                    '?'
                }
            })
            .collect()
    }

    fn errno() -> c_int {
        unsafe { *__errno_location() }
    }

    fn probe(path: &str) {
        let c = CString::new(path).unwrap();
        let fd = unsafe { open(c.as_ptr(), O_RDWR | O_NONBLOCK) };
        if fd < 0 {
            println!("{path}: open failed errno {}", errno());
            return;
        }
        println!("{path}: open ok");
        let mut cap: Capability = unsafe { std::mem::zeroed() };
        let rc = unsafe { ioctl(fd, VIDIOC_QUERYCAP, (&mut cap as *mut Capability).cast()) };
        if rc != 0 {
            println!("{path}: VIDIOC_QUERYCAP failed errno {}", errno());
        } else {
            println!(
                "{path}: driver {} card {} bus {} version {:#x} caps {:#010x} device_caps {:#010x}",
                text(&cap.driver),
                text(&cap.card),
                text(&cap.bus_info),
                cap.version,
                cap.capabilities,
                cap.device_caps
            );
        }
        for (kind, name) in [
            (1u32, "capture"),
            (2, "output"),
            (9, "capture_mplane"),
            (10, "output_mplane"),
        ] {
            for index in 0..32u32 {
                let mut d: FmtDesc = unsafe { std::mem::zeroed() };
                d.index = index;
                d.kind = kind;
                let rc = unsafe { ioctl(fd, VIDIOC_ENUM_FMT, (&mut d as *mut FmtDesc).cast()) };
                if rc != 0 {
                    if index == 0 {
                        println!("{path}: ENUM_FMT {name}: errno {}", errno());
                    }
                    break;
                }
                println!(
                    "{path}: ENUM_FMT {name} #{index}: {} {:?} flags {:#x}",
                    fourcc(d.pixelformat),
                    text(&d.description),
                    d.flags
                );
            }
        }
        unsafe { close(fd) };
        println!("{path}: closed");
    }

    pub fn main() {
        let paths: Vec<String> = std::env::args().skip(1).collect();
        for p in &paths {
            probe(p);
        }
    }
}

#[cfg(target_os = "linux")]
fn main() {
    run::main();
}

#[cfg(not(target_os = "linux"))]
fn main() {}
