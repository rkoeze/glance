use glance::{
    Error, Format, Inspection, Limits, Operation, Rect, Request, from_bytes, inspect, open,
};
use serde::Deserialize;
use std::{borrow::Cow, io::Cursor};

fn png_request(w: u32, h: u32) -> Request {
    Request {
        region: None,
        limits: Limits {
            max_width: w,
            max_height: h,
            max_bytes: 3_538_944,
            allowed_formats: vec![Format::Png],
        },
        jpeg_quality: None,
    }
}

fn pixels(data: &[u8]) -> Vec<u8> {
    let mut decoder = png::Decoder::new(Cursor::new(data)).read_info().unwrap();
    let mut result = vec![0; decoder.output_buffer_size().unwrap()];
    decoder.next_frame(&mut result).unwrap();
    result
}

#[cfg(unix)]
#[test]
fn open_rejects_a_fifo_without_waiting_for_a_writer() {
    use std::{process, sync::mpsc, time::Duration};

    let path = std::env::temp_dir().join(format!("glance-{}.png", process::id()));
    let status = process::Command::new("mkfifo").arg(&path).status().unwrap();
    assert!(status.success());

    // Bound the wait even if open() regresses to a blocking read.
    let (tx, rx) = mpsc::channel();
    let fifo = path.clone();
    std::thread::spawn(move || tx.send(open(fifo)).unwrap());
    let result = rx.recv_timeout(Duration::from_secs(3));
    std::fs::remove_file(path).unwrap();
    assert!(matches!(
        result.unwrap(),
        Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::InvalidInput
    ));
}

#[test]
fn boundaries() {
    let bytes = include_bytes!("../test/fixtures/exif-1.png");
    assert!(matches!(
        inspect(&bytes[..24], bytes.len()).unwrap(),
        Inspection::NeedMore(_)
    ));
    let source = from_bytes(bytes).unwrap();
    let mut req = png_request(5, 3);
    req.limits.max_bytes = bytes.len();
    let image = source.prepare(&req).unwrap();
    assert_eq!(image.operation, Operation::Passthrough);
    assert!(matches!(image.bytes, Cow::Borrowed(_)));
    assert_eq!(image.bytes.as_ptr(), bytes.as_ptr());
    assert_eq!(image.base64_len, bytes.len().div_ceil(3) * 4);
    req.limits.max_width -= 1;
    assert_eq!(source.plan(&req).unwrap().operation, Operation::Transform);
    req.limits.max_width += 1;
    req.limits.max_height -= 1;
    assert_eq!(source.plan(&req).unwrap().operation, Operation::Transform);
    req.limits.max_height += 1;
    req.limits.max_bytes -= 1;
    assert_eq!(source.plan(&req).unwrap().operation, Operation::Reencode);
    // A full fast-PNG buffer must not prevent the smaller balanced encoding.
    let smaller = source.prepare(&req).unwrap();
    assert!(smaller.bytes.len() <= req.limits.max_bytes);
    assert_eq!(pixels(&smaller.bytes), pixels(bytes));
    for max_bytes in [1, 56] {
        req.limits.max_bytes = max_bytes;
        assert!(matches!(source.prepare(&req), Err(Error::Constraints(_))));
    }
    for r in [
        Rect {
            x: u32::MAX,
            y: 0,
            width: 1,
            height: 1,
        },
        Rect {
            x: 1,
            y: 0,
            width: u32::MAX,
            height: 1,
        },
        Rect {
            x: 0,
            y: 2,
            width: 1,
            height: 2,
        },
        Rect {
            x: 0,
            y: 0,
            width: 0,
            height: 1,
        },
    ] {
        req.region = Some(r);
        assert!(matches!(
            source.plan(&req),
            Err(Error::InvalidRegion {
                width: 5,
                height: 3
            })
        ));
    }
}

#[derive(Deserialize)]
struct Case {
    file: String,
    orientation: u8,
    width: u32,
    height: u32,
    red: Option<Vec<u8>>,
}

#[test]
fn still_formats_upright_crops_and_retained_pixels() {
    let cases: Vec<Case> =
        serde_json::from_str(include_str!("../test/fixtures/cases.json")).unwrap();
    for case in cases {
        let src = open(format!("test/fixtures/{}", case.file)).unwrap();
        let meta = src.metadata().clone();
        assert_eq!(
            (meta.width, meta.height, meta.orientation),
            (case.width, case.height, case.orientation)
        );
        let decoded = src.decode().unwrap();
        let mut req = png_request(20, 20);
        let all = pixels(&src.prepare(&req).unwrap().bytes);
        if let Some(red) = &case.red {
            assert_eq!(all.iter().step_by(3).copied().collect::<Vec<_>>(), *red);
        }
        for x in 0..3 {
            req.region = Some(Rect {
                x,
                y: 1,
                width: 1,
                height: 2,
            });
            let crop = src.prepare(&req).unwrap();
            let retained = decoded.prepare(&req).unwrap();
            assert_eq!(crop.bytes, retained.bytes);
            let expected: Vec<u8> = (1..=2)
                .flat_map(|y| {
                    let i = (y * case.width + x) as usize * 3;
                    &all[i..i + 3]
                })
                .copied()
                .collect();
            assert_eq!(pixels(&crop.bytes), expected);
        }
        drop(decoded);
        drop(src);
        assert_eq!(meta.stored_width, 5);
    }
}

#[test]
fn zoom_and_reuse() {
    let src = open("test/fixtures/screen.png").unwrap();
    let mut req = png_request(1280, 720);
    let overview = src.prepare(&req).unwrap();
    let panel = Rect {
        x: 400,
        y: 100,
        width: 240,
        height: 160,
    };
    let region = overview.to_original_region(panel).unwrap();
    assert_eq!(
        region,
        Rect {
            x: 1200,
            y: 300,
            width: 720,
            height: 480
        }
    );
    assert!(overview.compatible("v1", "v1", &req));
    assert!(!overview.compatible("v1", "v2", &req));
    assert!(!overview.compatible("v1", "v1", &png_request(2000, 2000)));
    req.region = Some(region);
    assert!(!overview.compatible("v1", "v1", &req));
    let crop = src.prepare(&req).unwrap();
    let expected = pixels(&std::fs::read("test/fixtures/screen.png").unwrap());
    for (y, row) in pixels(&crop.bytes).chunks_exact(720 * 3).enumerate() {
        let i = ((300 + y) * 3840 + 1200) * 3;
        assert_eq!(row, &expected[i..i + row.len()]);
    }
    req.limits.max_width = 301;
    let reduced = src.prepare(&req).unwrap();
    assert_eq!(
        reduced
            .to_original_region(Rect {
                x: 1,
                y: 1,
                width: 1,
                height: 1
            })
            .unwrap(),
        Rect {
            x: 1202,
            y: 302,
            width: 3,
            height: 3
        }
    );
}

#[test]
fn fractional_area_depth_transparency_and_lossy_policy() {
    let alpha = open("test/fixtures/alpha.png").unwrap();
    let mut req = png_request(2, 1);
    assert_eq!(
        pixels(&alpha.prepare(&req).unwrap().bytes),
        [0, 0, 255, 85, 0, 170, 85, 255]
    );
    let gray = open("test/fixtures/gray16.png").unwrap();
    assert_eq!(pixels(&gray.prepare(&req).unwrap().bytes), [0, 86, 171, 0]);
    let interlaced = open("test/fixtures/interlaced.png").unwrap();
    assert_eq!(interlaced.metadata().interlaced, Some(true));
    assert_eq!(pixels(&interlaced.prepare(&req).unwrap().bytes), [7, 9]);
    req.limits.allowed_formats = vec![Format::Jpeg];
    assert!(matches!(gray.prepare(&req), Err(Error::Constraints(_))));
    req.jpeg_quality = Some(80);
    assert_eq!(gray.prepare(&req).unwrap().format, Format::Jpeg);
    assert!(matches!(alpha.prepare(&req), Err(Error::Constraints(_))));
    let webp = open("test/fixtures/grid.webp").unwrap();
    req.limits = Limits {
        max_width: 5,
        max_height: 3,
        max_bytes: 999,
        allowed_formats: vec![Format::Webp],
    };
    assert_eq!(
        webp.prepare(&req).unwrap().operation,
        Operation::Passthrough
    );
    req.limits.max_width = 4;
    assert!(matches!(webp.prepare(&req), Err(Error::Constraints(_))));
}

#[test]
fn jpeg_requires_a_terminal_end_marker() {
    let mut jpeg = include_bytes!("../test/fixtures/baseline.jpg").to_vec();
    // An APP segment can contain FF D9, for example at the end of a thumbnail.
    jpeg.splice(2..2, [0xff, 0xef, 0, 4, 0xff, 0xd9]);
    from_bytes(&jpeg).unwrap();
    let truncated = &jpeg[..jpeg.len() - 2];
    assert!(matches!(from_bytes(truncated), Err(Error::Corrupt)));

    jpeg.push(0);
    assert!(matches!(from_bytes(&jpeg), Err(Error::Corrupt)));
}

#[test]
fn large_jpeg_requires_a_streamable_scan_and_a_bounded_output() {
    // Alter only the header. These cases must be decided before reading entropy data.
    fn resize_header(bytes: &mut [u8], w: u16, h: u16) {
        let sof = bytes
            .windows(2)
            .position(|p| matches!(p, [0xff, 0xc0 | 0xc2]))
            .unwrap();
        bytes[sof + 5..sof + 7].copy_from_slice(&h.to_be_bytes());
        bytes[sof + 7..sof + 9].copy_from_slice(&w.to_be_bytes());
    }
    let mut baseline = include_bytes!("../test/fixtures/baseline.jpg").to_vec();
    resize_header(&mut baseline, 12901, 22870);
    let source = from_bytes(&baseline).unwrap();
    let plan = source.plan(&png_request(2000, 2000)).unwrap();
    assert!(source.metadata().scanline);
    assert_eq!((plan.width, plan.height), (1128, 2000));
    assert!(matches!(source.decode(), Err(Error::Resource(_))));
    assert!(matches!(
        source.plan(&png_request(10000, 10000)),
        Err(Error::Resource(_))
    ));

    let mut progressive = include_bytes!("../test/fixtures/progressive.jpg").to_vec();
    resize_header(&mut progressive, 12901, 22870);
    assert!(matches!(from_bytes(&progressive), Err(Error::Resource(_))));

    // A baseline frame can still have one scan per component. It needs buffering.
    let mut split = baseline.clone();
    let sos = split.windows(2).position(|p| p == [0xff, 0xda]).unwrap();
    split.splice(sos + 2..sos + 11, [0, 8, 1, 1, 0]);
    assert!(matches!(from_bytes(&split), Err(Error::Resource(_))));
    resize_header(&mut split, 9000, 9000);
    let source = from_bytes(&split).unwrap();
    assert!(!source.metadata().scanline);
    assert!(matches!(
        source.plan(&png_request(2000, 2000)),
        Err(Error::Resource(_))
    ));

    resize_header(&mut baseline, 15001, 20000);
    assert!(matches!(from_bytes(&baseline), Err(Error::Resource(_))));
}

#[test]
fn malformed_animated_and_resource_errors() {
    for path in ["animated.webp", "animated.png"] {
        assert!(matches!(
            open(format!("test/fixtures/{path}")),
            Err(Error::Unsupported)
        ));
    }
    let mut bytes = include_bytes!("../test/fixtures/exif-1.png").to_vec();
    assert!(matches!(
        from_bytes(&bytes[..bytes.len() - 1]),
        Err(Error::Corrupt)
    ));
    assert!(matches!(
        inspect(&bytes, glance::MAX_FILE_BYTES + 1),
        Err(Error::Resource(_))
    ));
    bytes[16..20].copy_from_slice(&u32::MAX.to_be_bytes());
    assert!(matches!(from_bytes(&bytes), Err(Error::Resource(_))));
}
