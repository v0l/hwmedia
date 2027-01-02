#![cfg(all(
    target_os = "linux",
    target_pointer_width = "64",
    feature = "nvidia",
    feature = "vaapi"
))]

use std::sync::{mpsc, Arc, Barrier};
use std::time::Duration;

use hwmedia::{NvidiaBackend, VaapiBackend};

const DEADLOCKED: Duration = Duration::from_secs(50);

#[test]
fn cuda_and_vaapi_probed_at_the_same_time_both_answer() {
    let start = Arc::new(Barrier::new(2));
    let (done, answers) = mpsc::channel();
    let probes: [(&str, fn()); 2] = [
        ("nvidia", || drop(NvidiaBackend::probe())),
        ("vaapi", || drop(VaapiBackend::probe())),
    ];
    for (name, probe) in probes {
        let (start, done) = (start.clone(), done.clone());
        std::thread::spawn(move || {
            start.wait();
            probe();
            done.send(name).unwrap();
        });
    }
    drop(done);
    for _ in 0..2 {
        answers
            .recv_timeout(DEADLOCKED)
            .expect("the CUDA and VA-API drivers wait for each other");
    }
}
