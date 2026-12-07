use hwmedia::fake::{FakeBackend, Script};
use hwmedia::{
    Backend, Capabilities, Codec, CodecCaps, DeviceIdentity, DeviceTarget, Direction, ErrorKind,
    Implementation, Layer, Media, VideoDecoderConfig,
};

fn identity(uuid: u8, pci: &str) -> DeviceIdentity {
    DeviceIdentity {
        uuid: Some([uuid; 16]),
        pci_bus_id: Some(pci.into()),
        ..Default::default()
    }
}

fn backend_on(device: DeviceIdentity) -> FakeBackend {
    let mut caps = Capabilities::empty("fake");
    let mut entry = CodecCaps::new(
        Media::Video,
        Direction::Decode,
        Codec::H264,
        Implementation::Hardware,
    );
    entry.device = Some(device);
    caps.entries.push(entry);
    FakeBackend::new(Script::new(caps))
}

fn config(target: Option<DeviceTarget>) -> VideoDecoderConfig {
    VideoDecoderConfig {
        codec: Codec::H264,
        width: 64,
        height: 64,
        device: target,
        ..Default::default()
    }
}

#[test]
fn decoder_opens_on_the_named_device() {
    let discrete = identity(1, "0000:21:00.0");
    let backend = backend_on(discrete.clone());
    assert!(backend
        .open_video_decoder(config(Some(DeviceTarget::from_pci_bus_id("21:00.0"))))
        .is_ok());
    assert!(backend
        .open_video_decoder(config(Some(DeviceTarget::from_uuid([1; 16]))))
        .is_ok());
    assert!(backend.open_video_decoder(config(None)).is_ok());
    assert!(backend
        .open_video_decoder(config(Some(discrete.into())))
        .is_ok());
}

#[test]
fn decoder_on_another_device_is_refused_naming_both() {
    let backend = backend_on(identity(1, "0000:21:00.0"));
    let error = backend
        .open_video_decoder(config(Some(DeviceTarget::from_pci_bus_id("0000:01:00.0"))))
        .err()
        .expect("refused");
    assert_eq!(error.kind, ErrorKind::Unsupported);
    assert_eq!(error.layer, Layer::Capability);
    assert!(error.message.contains("0000:01:00.0"), "{}", error.message);
    assert!(error.message.contains("0000:21:00.0"), "{}", error.message);
}

#[test]
fn capabilities_report_the_device_per_entry() {
    let backend = backend_on(identity(7, "0000:03:00.0"));
    let caps = backend.capabilities();
    assert_eq!(
        caps.entries[0].device.as_ref().and_then(|d| d.uuid),
        Some([7; 16])
    );
}

#[test]
fn identities_compare_on_shared_fields_only() {
    let a = identity(1, "0000:21:00.0");
    assert!(a.same_device(&DeviceIdentity {
        pci_bus_id: Some("21:00.0".into()),
        ..Default::default()
    }));
    assert!(!a.same_device(&DeviceIdentity {
        luid: Some(5),
        ..Default::default()
    }));
    assert!(!a.conflicts_with(&DeviceIdentity {
        luid: Some(5),
        ..Default::default()
    }));
    assert!(a.conflicts_with(&identity(2, "0000:21:00.0")));
    assert!(a.conflicts_with(&identity(1, "0000:01:00.0")));
}

#[cfg(feature = "wgpu")]
#[test]
fn importer_refuses_a_frame_from_another_device() {
    let frame = identity(1, "0000:21:00.0");
    let display = identity(2, "0000:00:02.0");
    let error = hwmedia::wgpu_import::ensure_same_device(&frame, &display).expect_err("refused");
    assert_eq!(error.kind, ErrorKind::Unsupported);
    assert_eq!(error.layer, Layer::Backend);
    assert!(error.message.contains("0000:21:00.0"), "{}", error.message);
    assert!(error.message.contains("0000:00:02.0"), "{}", error.message);
    assert!(hwmedia::wgpu_import::ensure_same_device(&frame, &frame.clone()).is_ok());
}
