#![cfg(feature = "metrics")]
use glance::{Format, Limits, Rect, Request, benchmark::decode, metrics::counts, prepare};

#[test]
fn work_counts_for_passthrough_retained_crops_and_retries() {
    let start = counts();
    let path = "tests/fixtures/screen.png";
    let mut request = Request {
        region: None,
        limits: Limits {
            max_width: 3840,
            max_height: 2160,
            max_bytes: std::fs::metadata(path).unwrap().len() as usize,
        },
    };
    prepare(path, &request).unwrap();
    let passthrough = counts();
    assert_eq!(passthrough.decodes, start.decodes);
    assert_eq!(passthrough.source_rasters, start.source_rasters);
    assert_eq!(passthrough.encode_attempts, start.encode_attempts);

    let decoded = decode(path).unwrap();
    for x in [0, 1200, 2400] {
        request.region = Some(Rect {
            x,
            y: 300,
            width: 720,
            height: 480,
        });
        decoded.prepare(&request).unwrap();
    }
    let crops = counts();
    assert_eq!(crops.decodes - passthrough.decodes, 1);
    assert_eq!(crops.source_rasters - passthrough.source_rasters, 1);
    assert_eq!(crops.encode_attempts - passthrough.encode_attempts, 3);

    let jpeg = "tests/fixtures/baseline.jpg";
    request.region = Some(Rect {
        x: 1,
        y: 0,
        width: 3,
        height: 2,
    });
    let before = counts();
    assert_eq!(prepare(jpeg, &request).unwrap().view.format, Format::Jpeg);
    assert_eq!(counts().encode_attempts - before.encode_attempts, 1);

    // All four JPEG qualities exceed this budget. PNG fits without shrinking.
    request.limits.max_bytes = 256;
    let before = counts();
    let crop = prepare(jpeg, &request).unwrap();
    assert_eq!(crop.view.format, Format::Png);
    assert_eq!((crop.view.width, crop.view.height), (3, 2));
    assert_eq!(counts().encode_attempts - before.encode_attempts, 5);
}
