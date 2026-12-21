#![cfg(all(target_os = "linux", target_pointer_width = "64"))]

use std::path::PathBuf;
use std::process::Command;
use std::sync::{Mutex, MutexGuard, OnceLock};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Flavor {
    V1,
    V2,
    V2WithoutCallback,
    NotNdl,
}

static BUILD: Mutex<()> = Mutex::new(());
static SERIAL: Mutex<()> = Mutex::new(());
static CURRENT: OnceLock<()> = OnceLock::new();

pub fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn build(flavor: Flavor) -> String {
    let _guard = BUILD.lock().unwrap_or_else(|e| e.into_inner());
    CURRENT.get_or_init(|| ());
    let name = format!("libfake_{flavor:?}.so").to_lowercase();
    let cfgs: &[&str] = match flavor {
        Flavor::V1 => &["feature_v1"],
        Flavor::V2 => &["feature_v2", "feature_callback"],
        Flavor::V2WithoutCallback => &["feature_v2"],
        Flavor::NotNdl => &[],
    };
    compile("fake_ndl", "fake/ndl.rs", &name, cfgs)
}

pub fn build_sdl() -> String {
    let _guard = BUILD.lock().unwrap_or_else(|e| e.into_inner());
    compile("fake_sdl", "fake/sdl.rs", "libfake_sdl.so", &[])
}

pub fn build_starfish() -> String {
    let _guard = BUILD.lock().unwrap_or_else(|e| e.into_inner());
    compile(
        "fake_starfish",
        "fake/starfish.rs",
        "libfake_starfish.so",
        &[],
    )
}

fn compile(crate_name: &str, source: &str, name: &str, cfgs: &[&str]) -> String {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("fake-ndl");
    std::fs::create_dir_all(&dir).unwrap();
    let out = dir.join(name);
    let source = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(source);
    let modified = |p: &PathBuf| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    if let (Some(built), Some(written)) = (modified(&out), modified(&source)) {
        if built > written {
            return out.to_string_lossy().into_owned();
        }
    }
    let staged = dir.join(format!("{name}.{}", std::process::id()));
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".into());
    let mut command = Command::new(rustc);
    command
        .arg("--edition=2021")
        .arg("--crate-type=cdylib")
        .arg(format!("--crate-name={crate_name}"))
        .arg("-Awarnings")
        .arg("-o")
        .arg(&staged)
        .arg(&source);
    for cfg in cfgs {
        command.arg("--cfg").arg(cfg);
    }
    let status = command.status().expect("rustc runs");
    assert!(status.success(), "the {crate_name} library did not build");
    std::fs::rename(&staged, &out).unwrap();
    out.to_string_lossy().into_owned()
}

pub struct Control {
    lib: libloading::Library,
}

impl Control {
    pub fn open(path: &str) -> Self {
        Self {
            lib: unsafe { libloading::Library::new(path) }.unwrap(),
        }
    }

    pub fn take_log(&self) -> Vec<String> {
        unsafe {
            let take: libloading::Symbol<unsafe extern "C" fn() -> *mut std::ffi::c_char> =
                self.lib.get(b"fake_log_take\0").unwrap();
            let free: libloading::Symbol<unsafe extern "C" fn(*mut std::ffi::c_char)> =
                self.lib.get(b"fake_free\0").unwrap();
            let raw = take();
            let text = std::ffi::CStr::from_ptr(raw).to_string_lossy().into_owned();
            free(raw);
            text.lines().map(str::to_string).collect()
        }
    }

    pub fn fail(&self, call: &str, after: u32) {
        unsafe {
            let f: libloading::Symbol<unsafe extern "C" fn(*const std::ffi::c_char, u32)> =
                self.lib.get(b"fake_fail\0").unwrap();
            let name = std::ffi::CString::new(call).unwrap();
            f(name.as_ptr(), after);
        }
    }

    pub fn clear(&self) {
        unsafe {
            let f: libloading::Symbol<unsafe extern "C" fn()> =
                self.lib.get(b"fake_clear_failures\0").unwrap();
            f();
        }
        self.take_log();
    }

    pub fn set_render_len(&self, len: i32) {
        unsafe {
            let f: libloading::Symbol<unsafe extern "C" fn(i32)> =
                self.lib.get(b"fake_set_render_len\0").unwrap();
            f(len);
        }
    }

    pub fn set_audio_avail(&self, avail: i32) {
        unsafe {
            let f: libloading::Symbol<unsafe extern "C" fn(i32)> =
                self.lib.get(b"fake_set_audio_avail\0").unwrap();
            f(avail);
        }
    }
}
