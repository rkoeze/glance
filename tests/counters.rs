#![cfg(feature = "metrics")]
use glance::{Format, Limits, Rect, Request, metrics::counts, open};

#[test]
fn inspection_passthrough_decode_and_replay_do_only_the_requested_work() {
    let start = counts();
    let source = open("tests/fixtures/screen.png").unwrap();
    let metadata = source.metadata().clone();
    let mut request = Request {
        region: None,
        limits: Limits {
            max_width: metadata.width,
            max_height: metadata.height,
            max_bytes: metadata.encoded_len,
        },
    };
    let original = source.prepare(&request).unwrap();
    assert_eq!(counts().decodes, start.decodes);
    assert_eq!(counts().source_rasters, start.source_rasters);
    assert_eq!(counts().encode_attempts, start.encode_attempts);
    assert!(original.view.compatible("one", "one", &request));
    let replay = original.into_owned();

    let decoded = source.decode().unwrap();
    drop(source);
    assert!(replay.view.compatible("one", "one", &request));
    assert_eq!(replay.bytes.len(), metadata.encoded_len);
    for x in [0, 1200, 2400] {
        request.region = Some(Rect {
            x,
            y: 300,
            width: 720,
            height: 480,
        });
        let view = decoded.prepare(&request).unwrap().view;
        assert!(view.compatible("one", "one", &request));
        assert!(!view.compatible("one", "two", &request));
    }
    drop(decoded);
    assert_eq!(metadata.width, 3840);
    assert_eq!(counts().decodes - start.decodes, 1);
    assert_eq!(counts().source_rasters - start.source_rasters, 1);
    assert_eq!(counts().encode_attempts - start.encode_attempts, 3);

    let jpeg = open("tests/fixtures/baseline.jpg").unwrap();
    request.region = Some(Rect {
        x: 1,
        y: 0,
        width: 3,
        height: 2,
    });
    let before = counts();
    assert_eq!(jpeg.prepare(&request).unwrap().view.format, Format::Jpeg);
    assert_eq!(counts().encode_attempts - before.encode_attempts, 1);

    // All four JPEG qualities exceed this budget. PNG fits without shrinking.
    request.limits.max_bytes = 256;
    let before = counts();
    let crop = jpeg.prepare(&request).unwrap();
    assert_eq!(crop.view.format, Format::Png);
    assert_eq!((crop.view.width, crop.view.height), (3, 2));
    assert_eq!(counts().encode_attempts - before.encode_attempts, 5);
}
