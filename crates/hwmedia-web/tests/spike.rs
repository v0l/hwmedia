#![cfg(target_arch = "wasm32")]

use wasm_bindgen::JsValue;
use wasm_bindgen_futures::JsFuture;
use wasm_bindgen_test::*;

wasm_bindgen_test_configure!(run_in_browser);

async fn supported(kind: &str, json: &str) -> String {
    let config = js_sys::JSON::parse(json).unwrap();
    let global = js_sys::global();
    let ctor = js_sys::Reflect::get(&global, &JsValue::from_str(kind)).unwrap();
    if ctor.is_undefined() {
        return "no class".into();
    }
    let f = js_sys::Reflect::get(&ctor, &JsValue::from_str("isConfigSupported")).unwrap();
    let f: js_sys::Function = f.into();
    let promise = f.call1(&ctor, &config).unwrap();
    match JsFuture::from(js_sys::Promise::from(promise)).await {
        Ok(v) => js_sys::JSON::stringify(&js_sys::Reflect::get(&v, &JsValue::from_str("supported")).unwrap())
            .unwrap()
            .into(),
        Err(e) => format!("err {e:?}"),
    }
}

#[wasm_bindgen_test]
async fn matrix() {
    let mut lines = Vec::new();
    for hw in ["no-preference", "prefer-hardware", "prefer-software"] {
        for (kind, codec) in [
            ("VideoDecoder", "avc1.64001f"),
            ("VideoDecoder", "vp8"),
            ("VideoDecoder", "vp09.00.10.08"),
            ("VideoDecoder", "av01.0.08M.08"),
            ("VideoDecoder", "hvc1.1.6.L120.B0"),
            ("VideoEncoder", "avc1.64001f"),
            ("VideoEncoder", "vp8"),
            ("VideoEncoder", "vp09.00.10.08"),
            ("VideoEncoder", "av01.0.08M.08"),
        ] {
            let json = format!(
                r#"{{"codec":"{codec}","codedWidth":640,"codedHeight":360,"width":640,"height":360,"bitrate":1000000,"framerate":30,"hardwareAcceleration":"{hw}"}}"#
            );
            lines.push(format!("{kind} {codec} {hw}: {}", supported(kind, &json).await));
        }
    }
    for (kind, codec) in [("AudioDecoder", "mp4a.40.2"), ("AudioDecoder", "opus"), ("AudioEncoder", "opus"), ("AudioEncoder", "mp4a.40.2")] {
        let json = format!(r#"{{"codec":"{codec}","sampleRate":48000,"numberOfChannels":2,"bitrate":64000}}"#);
        lines.push(format!("{kind} {codec}: {}", supported(kind, &json).await));
    }
    panic!("MATRIX\n{}", lines.join("\n"));
}
