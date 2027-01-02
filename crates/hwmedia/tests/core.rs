use hwmedia::fake::{FakeBackend, Script};
use hwmedia::{
    Backend, Capabilities, ChromaFormat, Chunk, Codec, CodecCaps, Direction, EmptyBackend,
    ErrorKind, Event, Implementation, Layer, Media, SubmitError, VideoDecoderConfig,
    VideoEncoderConfig,
};

fn config(codec: Codec) -> VideoDecoderConfig {
    VideoDecoderConfig {
        codec,
        width: 640,
        height: 360,
        ..Default::default()
    }
}

#[test]
fn prores_yuv420_is_refused_not_upgraded() {
    let mut decode_caps = Capabilities::empty("fake");
    let mut decode_entry = CodecCaps::new(
        Media::Video,
        Direction::Decode,
        Codec::ProRes,
        Implementation::Hardware,
    );
    decode_entry.bit_depths = vec![10];
    decode_entry.chroma_formats = vec![ChromaFormat::Yuv422];
    decode_caps.entries.push(decode_entry);
    let mut decoder = config(Codec::ProRes);
    decoder.bit_depth = 10;
    let refused = decode_caps
        .check(Media::Video, Direction::Decode, &decoder)
        .err()
        .unwrap();
    assert_eq!(refused.kind, ErrorKind::Unsupported, "{refused}");

    let mut encode_caps = Capabilities::empty("fake");
    let mut encode_entry = CodecCaps::new(
        Media::Video,
        Direction::Encode,
        Codec::ProRes,
        Implementation::Hardware,
    );
    encode_entry.bit_depths = vec![10];
    encode_entry.chroma_formats = vec![ChromaFormat::Yuv422, ChromaFormat::Yuv444];
    encode_caps.entries.push(encode_entry);
    let encoder = VideoEncoderConfig {
        codec: Codec::ProRes,
        width: 640,
        height: 360,
        frame_rate_num: 30,
        frame_rate_den: 1,
        bit_depth: 10,
        chroma: ChromaFormat::Yuv420,
        bitrate_bps: 20_000_000,
        ..Default::default()
    };
    let refused = encode_caps
        .check(Media::Video, Direction::Encode, &encoder)
        .err()
        .unwrap();
    assert_eq!(refused.kind, ErrorKind::Unsupported, "{refused}");
}

#[test]
fn empty_backend_reports_everything_unsupported() {
    let backend = EmptyBackend::new("empty");
    assert!(backend.capabilities().entries.is_empty());
    let error = backend
        .open_video_decoder(config(Codec::H264))
        .err()
        .unwrap();
    assert_eq!(error.kind, ErrorKind::Unsupported);
    assert_eq!(error.layer, Layer::Capability);
}

#[test]
fn not_hardware_path_needs_opt_in() {
    let mut caps = Capabilities::empty("fake");
    caps.entries.push(CodecCaps::new(
        Media::Video,
        Direction::Decode,
        Codec::H264,
        Implementation::NotHardware,
    ));
    let backend = FakeBackend::new(Script::new(caps));
    let refused = backend
        .open_video_decoder(config(Codec::H264))
        .err()
        .unwrap();
    assert_eq!(refused.kind, ErrorKind::NoHardware);
    let mut allowed = config(Codec::H264);
    allowed.allow_not_hardware = true;
    assert!(backend.open_video_decoder(allowed).is_ok());
}

#[test]
fn short_side_above_capability_is_unsupported_in_either_orientation() {
    let mut caps = Capabilities::empty("fake");
    let mut entry = CodecCaps::new(
        Media::Video,
        Direction::Decode,
        Codec::H264,
        Implementation::Hardware,
    );
    entry.max_width = 640;
    entry.max_height = 640;
    entry.max_short_side = 320;
    caps.entries.push(entry);
    let check = |width, height| {
        let mut asked = config(Codec::H264);
        asked.width = width;
        asked.height = height;
        caps.check(Media::Video, Direction::Decode, &asked)
    };
    assert!(check(640, 320).is_ok());
    assert!(check(320, 640).is_ok());
    let error = check(640, 336).unwrap_err();
    assert_eq!(error.kind, ErrorKind::Unsupported, "{error}");
    assert!(caps.table().contains("short side <= 320"));
}

#[test]
fn size_above_capability_is_unsupported() {
    let mut caps = Capabilities::empty("fake");
    let mut entry = CodecCaps::new(
        Media::Video,
        Direction::Decode,
        Codec::H264,
        Implementation::Hardware,
    );
    entry.max_width = 320;
    entry.max_height = 240;
    caps.entries.push(entry);
    let backend = FakeBackend::new(Script::new(caps));
    let error = backend
        .open_video_decoder(config(Codec::H264))
        .err()
        .unwrap();
    assert_eq!(error.kind, ErrorKind::Unsupported);
}

#[test]
fn scripted_failure_closes_the_instance_until_reset() {
    let mut caps = Capabilities::empty("fake");
    caps.entries.push(CodecCaps::new(
        Media::Video,
        Direction::Decode,
        Codec::H264,
        Implementation::Hardware,
    ));
    let mut script = Script::new(caps);
    script.fail_at_submit = Some(1);
    let backend = FakeBackend::new(script);
    let mut decoder = backend.open_video_decoder(config(Codec::H264)).unwrap();
    decoder.submit(Chunk::new(vec![0], 0, true)).ok().unwrap();
    decoder.submit(Chunk::new(vec![0], 1, false)).ok().unwrap();
    let mut saw_error = false;
    while let Some(event) = decoder.poll() {
        saw_error |= matches!(event, Event::Error(_));
    }
    assert!(saw_error);
    match decoder.submit(Chunk::new(vec![0], 2, false)) {
        Err(SubmitError::Failed(e, _)) => assert_eq!(e.kind, ErrorKind::Platform(-1)),
        _ => panic!("a failed instance accepted input"),
    }
    decoder.reset().unwrap();
    assert!(decoder.submit(Chunk::new(vec![0], 3, true)).is_ok());
}
