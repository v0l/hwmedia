use android_activity::AndroidApp;

#[no_mangle]
fn android_main(app: AndroidApp) {
    android_logger::init_once(
        android_logger::Config::default()
            .with_tag("sinkprobe")
            .with_max_level(log::LevelFilter::Debug),
    );
    let readings = hwmedia::sink::read_all();
    let mut text = String::new();
    let mut json = Vec::new();
    for reading in &readings {
        text.push_str(&hwmedia::sink::text(reading));
        json.push(hwmedia::sink::json(reading));
    }
    let json = format!("[{}]", json.join(","));
    for line in text.lines() {
        log::info!("{line}");
    }
    log::info!("json {json}");
    if let Some(dir) = app.internal_data_path() {
        let _ = std::fs::write(dir.join("sink.txt"), &text);
        let _ = std::fs::write(dir.join("sink.json"), &json);
    }
    let recording =
        hwmedia::sink::android_recorded::record(&*hwmedia::sink::android::system());
    match &recording {
        Ok(text) => log::info!("recording\n{text}"),
        Err(why) => log::error!("recording failed: {why}"),
    }
    if let Some(dir) = app.internal_data_path() {
        let text = recording.unwrap_or_else(|why| format!("error {why}\n"));
        let _ = std::fs::write(dir.join("recording.txt"), text);
    }
    app.config();
}
