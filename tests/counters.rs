#![cfg(feature = "metrics")]
use glance::{Format, Limits, Rect, Request, metrics::counts, open};

#[test]
fn inspection_passthrough_decode_and_replay_do_only_the_requested_work() {
    let start = counts();
    let source = open("test/fixtures/screen.png").unwrap();
    let metadata = source.metadata().clone();
    let mut request = Request {
        region: None,
        limits: Limits {
            max_width: metadata.width,
            max_height: metadata.height,
            max_bytes: metadata.encoded_len,
            allowed_formats: vec![Format::Png],
        },
        jpeg_quality: None,
    };
    let original = source.prepare(&request).unwrap();
    assert_eq!(counts().decodes, start.decodes);
    assert_eq!(counts().source_rasters, start.source_rasters);
    assert_eq!(counts().encode_attempts, start.encode_attempts);
    assert!(original.compatible("one", "one", &request));
    let replay = original.into_owned();

    let decoded = source.decode().unwrap();
    drop(source);
    assert!(replay.compatible("one", "one", &request));
    assert_eq!(replay.bytes.len(), metadata.encoded_len);
    for x in [0, 1200, 2400] {
        request.region = Some(Rect {
            x,
            y: 300,
            width: 720,
            height: 480,
        });
        let view = decoded.prepare(&request).unwrap();
        assert!(view.compatible("one", "one", &request));
        assert!(!view.compatible("one", "two", &request));
    }
    drop(decoded);
    assert_eq!(metadata.width, 3840);
    assert_eq!(counts().decodes - start.decodes, 1);
    assert_eq!(counts().source_rasters - start.source_rasters, 1);
    assert_eq!(counts().encode_attempts - start.encode_attempts, 3);
}
