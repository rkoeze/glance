use glance::{Error, Format, Inspection, Limits, Rect, Request, from_bytes, inspect, open};
use serde::Deserialize;
use std::{borrow::Cow, io::Cursor};

fn image_request(w: u32, h: u32) -> Request {
    Request {
        region: None,
        limits: Limits {
            max_width: w,
            max_height: h,
            max_bytes: 3_538_944,
        },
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
    let mut req = image_request(5, 3);
    req.limits.max_bytes = bytes.len();
    let image = source.prepare(&req).unwrap();
    assert!(matches!(image.bytes, Cow::Borrowed(_)));
    assert_eq!(image.bytes.as_ptr(), bytes.as_ptr());
    assert_eq!(image.bytes.len(), bytes.len());
    let view = serde_json::to_value(&image.view).unwrap();
    assert!(view.get("binaryLen").is_none());
    assert!(view.get("jpegQuality").is_none());
    assert!(image.view.compatible("v1", "v1", &req));
    req.limits.max_width -= 1;
    assert_eq!(source.prepare(&req).unwrap().view.width, 4);
    req.limits.max_width += 1;
    req.limits.max_height -= 1;
    assert_eq!(source.prepare(&req).unwrap().view.height, 2);
    req.limits.max_height += 1;
    req.limits.max_bytes -= 1;
    assert!(!image.view.compatible("v1", "v1", &req));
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
            source.prepare(&req),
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
        let mut req = image_request(20, 20);
        // Only PNG fits these tiny fixtures in 256 bytes, so we can compare exact samples.
        req.limits.max_bytes = 256;
        let all = pixels(&decoded.prepare(&req).unwrap().bytes);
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
    let mut req = image_request(1280, 720);
    let overview = src.prepare(&req).unwrap().view;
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
    assert!(!overview.compatible("v1", "v1", &image_request(2000, 2000)));
    req.region = Some(region);
    assert!(!overview.compatible("v1", "v1", &req));
    let crop = src.prepare(&req).unwrap();
    let expected = pixels(&std::fs::read("test/fixtures/screen.png").unwrap());
    for (y, row) in pixels(&crop.bytes).chunks_exact(720 * 3).enumerate() {
        let i = ((300 + y) * 3840 + 1200) * 3;
        assert_eq!(row, &expected[i..i + row.len()]);
    }
    req.limits.max_width = 301;
    let reduced = src.prepare(&req).unwrap().view;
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
fn fractional_area_depth_transparency_and_format_selection() {
    let alpha = open("test/fixtures/alpha.png").unwrap();
    let mut req = image_request(2, 1);
    assert_eq!(
        pixels(&alpha.prepare(&req).unwrap().bytes),
        [0, 0, 255, 85, 0, 170, 85, 255]
    );
    let gray = open("test/fixtures/gray16.png").unwrap();
    assert_eq!(pixels(&gray.prepare(&req).unwrap().bytes), [0, 86, 171, 0]);
    let interlaced = open("test/fixtures/interlaced.png").unwrap();
    assert_eq!(interlaced.metadata().interlaced, Some(true));
    assert_eq!(pixels(&interlaced.prepare(&req).unwrap().bytes), [7, 9]);
    let webp = open("test/fixtures/grid.webp").unwrap();
    req = image_request(5, 3);
    let image = webp.prepare(&req).unwrap();
    assert!(matches!(image.bytes, Cow::Borrowed(_)));
    req.limits.max_width = 4;
    assert_eq!(webp.prepare(&req).unwrap().view.format, Format::Png);
}

#[test]
fn jpeg_overviews_use_reduced_idct_but_crops_use_the_original() {
    use zune_jpeg::{JpegDecoder, JpegScale::*, zune_core::bytestream::ZCursor};

    let rgb: Vec<u8> = (0..32 * 16 * 3).map(|i| (i * 37 + i / 7) as u8).collect();
    for progressive in [false, true] {
        let mut jpeg = Vec::new();
        let mut encoder = jpeg_encoder::Encoder::new(&mut jpeg, 90);
        encoder.set_progressive(progressive);
        encoder
            .encode(&rgb, 32, 16, jpeg_encoder::ColorType::Rgb)
            .unwrap();
        let source = from_bytes(&jpeg).unwrap();
        let original = source.decode().unwrap();

        for (n, scale) in [(1, Eighth), (2, Quarter), (3, ThreeEighths), (4, Half)] {
            let mut req = image_request(n * 4, n * 2);
            req.limits.max_bytes = 580; // Inspect the rendered samples via PNG.
            let overview = source.prepare(&req).unwrap();
            let mut decoder = JpegDecoder::new(ZCursor::new(&jpeg));
            let mut expected = vec![0; (n * 4 * n * 2 * 3) as usize];
            decoder.decode_scaled_into(scale, &mut expected).unwrap();
            assert_eq!(pixels(&overview.bytes), expected);
            assert_eq!(
                (overview.view.source_width, overview.view.source_height),
                (32, 16)
            );
            assert_eq!((overview.view.width, overview.view.height), (n * 4, n * 2));

            let region = overview
                .view
                .to_original_region(Rect {
                    x: n,
                    y: n,
                    width: 2 * n,
                    height: n,
                })
                .unwrap();
            assert_eq!(
                region,
                Rect {
                    x: 8,
                    y: 8,
                    width: 16,
                    height: 8
                }
            );
            req.region = Some(region);
            let crop = source.prepare(&req).unwrap();
            assert_eq!(crop.bytes, original.prepare(&req).unwrap().bytes);
        }
    }
}

#[test]
fn reduced_jpeg_weights_partial_edge_blocks_before_rotation() {
    use zune_jpeg::{JpegDecoder, JpegScale, zune_core::bytestream::ZCursor};
    let rgb: Vec<u8> = (0..17 * 9)
        .flat_map(|i| [(i % 17 * 15) as u8, (i / 17 * 30) as u8, 0])
        .collect();
    let mut jpeg = Vec::new();
    let mut encoder = jpeg_encoder::Encoder::new(&mut jpeg, 95);
    // EXIF 6 rotates the 17 × 9 source clockwise to 9 × 17.
    encoder
        .add_app_segment(
            1,
            b"Exif\0\0II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x06\0\0\0\0\0\0\0".to_vec(),
        )
        .unwrap();
    encoder
        .encode(&rgb, 17, 9, jpeg_encoder::ColorType::Rgb)
        .unwrap();

    // At 1/8, the three columns cover 8, 8 and 1 original pixels, the rows 8 and 1.
    // Each output pixel spans 8.5 columns. Double the horizontal weights to keep integers.
    let mut samples = [0u8; 3 * 2 * 3];
    JpegDecoder::new(ZCursor::new(&jpeg))
        .decode_scaled_into(JpegScale::Eighth, &mut samples)
        .unwrap();
    let mut expected = Vec::new();
    for weights in [[16, 1, 0], [0, 15, 2]] {
        for c in 0..3 {
            let mut sum = 0;
            for (x, weight) in weights.into_iter().enumerate() {
                let i = x * 3 + c;
                sum += weight * (8 * u32::from(samples[i]) + u32::from(samples[i + 9]));
            }
            expected.push(((sum + 76) / 153) as u8);
        }
    }
    let source = from_bytes(&jpeg).unwrap();
    let mut request = image_request(2, 2);
    request.limits.max_bytes = 256;
    let overview = source.prepare(&request).unwrap();
    assert_eq!(
        (overview.view.source_width, overview.view.source_height),
        (9, 17)
    );
    assert_eq!((overview.view.width, overview.view.height), (1, 2));
    assert_eq!(pixels(&overview.bytes), expected);
}

#[test]
fn opaque_crops_drop_only_the_alpha_samples_at_full_precision() {
    let mut png = Vec::new();
    let mut encoder = png::Encoder::new(&mut png, 3, 1);
    encoder.set_color(png::ColorType::GrayscaleAlpha);
    encoder.set_depth(png::BitDepth::Sixteen);
    let samples = [1, 2, 255, 255, 3, 4, 255, 255, 5, 6, 255, 254];
    encoder
        .write_header()
        .unwrap()
        .write_image_data(&samples)
        .unwrap();
    let source = from_bytes(&png).unwrap();
    let decoded = source.decode().unwrap();
    let mut req = image_request(3, 1);
    assert_eq!(source.prepare(&req).unwrap().bytes.as_ref(), png);
    assert_eq!(pixels(&decoded.prepare(&req).unwrap().bytes), samples);
    req.region = Some(Rect {
        x: 0,
        y: 0,
        width: 2,
        height: 1,
    });
    let crop = source.prepare(&req).unwrap();
    assert_eq!(pixels(&crop.bytes), [1, 2, 3, 4]);
    assert_eq!(crop.bytes, decoded.prepare(&req).unwrap().bytes);
    assert_eq!(source.metadata().alpha, Some(true));
    assert_eq!(decoded.metadata().alpha, Some(true));
}

#[test]
fn tight_budgets_trigger_automatic_jpeg_retries_then_downscaling() {
    let mut input = Vec::new();
    let mut encoder = png::Encoder::new(&mut input, 64, 64);
    encoder.set_color(png::ColorType::Rgb);
    let pixels: Vec<u8> = (0..64)
        .flat_map(|y| (0..64).flat_map(move |x| [(x * y) as u8, 255, 255]))
        .collect();
    encoder
        .write_header()
        .unwrap()
        .write_image_data(&pixels)
        .unwrap();
    let source = from_bytes(&input).unwrap();
    let mut req: Request =
        serde_json::from_str(r#"{"limits":{"maxWidth":63,"maxHeight":64,"maxBytes":3000}}"#)
            .unwrap();
    let first = source.prepare(&req).unwrap();
    assert_eq!(first.view.format, Format::Jpeg);
    assert_eq!((first.view.width, first.view.height), (63, 63));
    req.limits.max_bytes = first.bytes.len() - 1;
    let retry = source.prepare(&req).unwrap();
    assert_eq!(retry.view.format, Format::Jpeg);
    assert_eq!((retry.view.width, retry.view.height), (63, 63));
    assert!(retry.bytes.len() <= req.limits.max_bytes);
    assert!(retry.view.compatible("v1", "v1", &req));
    req.limits.max_bytes = 3000;
    assert!(!retry.view.compatible("v1", "v1", &req));

    req.limits.max_bytes = 1000;
    let small = source.prepare(&req).unwrap();
    assert!(small.bytes.len() <= req.limits.max_bytes);
    assert!(small.view.width < 63);
    assert_eq!(small.view.width, small.view.height);
    assert_eq!(small.view.source_rect.width, 64);
    assert_eq!(
        source.decode().unwrap().prepare(&req).unwrap().bytes,
        small.bytes
    );
    assert!(small.view.compatible("v1", "v1", &req));
    req.limits.max_bytes = 3000;
    assert!(!small.view.compatible("v1", "v1", &req));
    req.limits.max_bytes = 60; // Above the header check, but cannot fit even 1 × 1.
    assert!(matches!(source.prepare(&req), Err(Error::Constraints(_))));
}

#[test]
fn downscaled_overview_maps_back_to_upright_original_pixels() {
    let source = open("test/fixtures/exif-6.png").unwrap();
    let direct = source.prepare(&image_request(2, 3)).unwrap();
    let mut req = image_request(3, 5);
    req.limits.max_bytes = 103; // Balanced PNG fits at 2 × 3, not at 3 × 5.
    let smaller = source.prepare(&req).unwrap();
    assert_eq!((smaller.view.width, smaller.view.height), (2, 3));
    assert_eq!(pixels(&smaller.bytes), pixels(&direct.bytes));

    // One overview pixel covers six original pixels, not one averaged sample.
    let region = smaller
        .view
        .to_original_region(Rect {
            x: 1,
            y: 1,
            width: 1,
            height: 1,
        })
        .unwrap();
    let crop = source
        .prepare(&Request {
            region: Some(region),
            ..req
        })
        .unwrap();
    assert_eq!(crop.view.format, Format::Png);
    assert_eq!((crop.view.width, crop.view.height), (2, 3));
    let red: Vec<_> = pixels(&crop.bytes).into_iter().step_by(3).collect();
    assert_eq!(red, [7, 2, 8, 3, 9, 4]);
}

#[test]
fn jpeg_trailers_do_not_count_toward_the_output_budget() {
    let mut jpeg = include_bytes!("../test/fixtures/baseline.jpg").to_vec();
    // An embedded thumbnail ends before the primary image's first scan.
    jpeg.splice(2..2, [0xff, 0xef, 0, 4, 0xff, 0xd9]);
    let mut req = image_request(5, 3);
    req.limits.max_bytes = jpeg.len();
    for trailer in [
        b"\0".as_slice(),
        b"Image_UTC_Data\0SEFH\0SEFT",
        b"extra\xff\xd9data",
    ] {
        let file = [jpeg.as_slice(), trailer].concat();
        let source = from_bytes(&file).unwrap();
        assert_eq!(source.metadata().encoded_len, file.len());
        let image = source.prepare(&req).unwrap();
        assert!(matches!(image.bytes, Cow::Borrowed(_)));
        assert_eq!(image.bytes.as_ptr(), file.as_ptr());
        assert_eq!(image.bytes.as_ref(), jpeg);
        assert!(image.view.compatible("v1", "v1", &req));
        let mut tighter = req.clone();
        tighter.limits.max_bytes -= 1;
        assert!(!image.view.compatible("v1", "v1", &tighter));
        let reencoded = source.prepare(&tighter).unwrap();
        assert_eq!(reencoded.view.format, Format::Jpeg);
        assert!(reencoded.bytes.len() <= tighter.limits.max_bytes);
    }
}

#[test]
fn jpeg_trailers_preserve_progressive_scans() {
    let jpeg = include_bytes!("../test/fixtures/progressive.jpg");
    let file = [jpeg.as_slice(), &[0; 8192]].concat();
    let source = from_bytes(&file).unwrap();
    let req = image_request(2, 2);
    let original = from_bytes(jpeg).unwrap();
    let expected = original.prepare(&req).unwrap();
    assert_eq!(expected.view.format, Format::Jpeg);
    assert_eq!(source.prepare(&req).unwrap().bytes, expected.bytes);
    let decoded = source.decode().unwrap();
    assert_eq!(decoded.metadata().encoded_len, file.len());
    assert_eq!(decoded.prepare(&req).unwrap().bytes, expected.bytes);
}

#[test]
fn jpeg_requires_the_primary_image_end_marker() {
    let mut jpeg = include_bytes!("../test/fixtures/baseline.jpg").to_vec();
    jpeg.splice(2..2, [0xff, 0xef, 0, 4, 0xff, 0xd9]);
    let truncated = &jpeg[..jpeg.len() - 2];
    for suffix in [
        b"".as_slice(),
        b"\xff",
        b"\xff\x00\xd9",               // Escaped FF, not a marker.
        b"\xff\xfe\x00\x05\xff\xd9\0", // EOI inside a comment after the scan.
        b"\xff\xfe\x00\x01\xff\xd9\0", // Invalid segment length.
        b"\xff\xfe\xff\xff\xff\xd9\0", // Truncated segment.
    ] {
        let file = [truncated, suffix].concat();
        assert!(matches!(from_bytes(&file), Err(Error::Corrupt)));
    }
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
    assert!(matches!(source.decode(), Err(Error::Resource(_))));
    assert!(matches!(
        source.prepare(&image_request(10000, 10000)),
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
    assert!(matches!(
        source.prepare(&image_request(2000, 2000)),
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
