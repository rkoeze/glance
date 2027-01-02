#[cfg(feature = "benchmarks")]
use glance::benchmark::{decode, to_original_region};
use glance::{Error, Format, Limits, Rect, Request, prepare};
use serde::Deserialize;
use std::{
    fs::{self, File},
    io::{Cursor, Write},
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};

// Exercise the same path-based API for generated and malformed fixtures.
struct TempImage(PathBuf);

impl TempImage {
    fn new(bytes: &[u8]) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "glance-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed),
        ));
        File::create_new(&path).unwrap().write_all(bytes).unwrap();
        Self(path)
    }
}

impl Drop for TempImage {
    fn drop(&mut self) {
        fs::remove_file(&self.0).unwrap();
    }
}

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

fn rect(x: u32, y: u32, width: u32, height: u32) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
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
fn prepare_rejects_a_fifo_without_waiting_for_a_writer() {
    use std::{process, sync::mpsc, time::Duration};

    let path = std::env::temp_dir().join(format!("glance-{}.png", process::id()));
    let status = process::Command::new("mkfifo").arg(&path).status().unwrap();
    assert!(status.success());

    // Bound the wait even if prepare() regresses to a blocking read.
    let (tx, rx) = mpsc::channel();
    let fifo = path.clone();
    std::thread::spawn(move || tx.send(prepare(fifo, &image_request(1, 1))).unwrap());
    let result = rx.recv_timeout(Duration::from_secs(3));
    std::fs::remove_file(path).unwrap();
    assert!(matches!(
        result.unwrap(),
        Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::InvalidInput
    ));
}

#[test]
fn each_prepare_reopens_the_path_and_returns_independent_bytes() {
    let png = include_bytes!("fixtures/exif-1.png");
    let jpeg = include_bytes!("fixtures/baseline.jpg");
    let input = TempImage::new(png);
    let request = image_request(5, 3);
    let first = prepare(&input.0, &request).unwrap();
    fs::write(&input.0, jpeg).unwrap();
    let second = prepare(&input.0, &request).unwrap();
    drop(input);
    assert_eq!(first.bytes, png);
    assert_eq!(first.view.format, Format::Png);
    assert_eq!(second.bytes, jpeg);
    assert_eq!(second.view.format, Format::Jpeg);
}

#[test]
fn boundaries() {
    let bytes = include_bytes!("fixtures/exif-1.png");
    let path = "tests/fixtures/exif-1.png";
    let mut req = image_request(5, 3);
    req.limits.max_bytes = bytes.len();
    assert_eq!(prepare(path, &req).unwrap().bytes, bytes);
    req.limits.max_width -= 1;
    assert_eq!(prepare(path, &req).unwrap().view.width, 4);
    req.limits.max_width += 1;
    req.limits.max_height -= 1;
    assert_eq!(prepare(path, &req).unwrap().view.height, 2);
    req.limits.max_height += 1;
    req.limits.max_bytes -= 1;
    // A full fast-PNG buffer must not prevent the smaller balanced encoding.
    let smaller = prepare(path, &req).unwrap();
    assert!(smaller.bytes.len() <= req.limits.max_bytes);
    assert_eq!(pixels(&smaller.bytes), pixels(bytes));
    for max_bytes in [1, 56] {
        req.limits.max_bytes = max_bytes;
        assert!(matches!(prepare(path, &req), Err(Error::Constraints(_))));
    }
    for (x, y, w, h) in [
        (u32::MAX, 0, 1, 1),
        (1, 0, u32::MAX, 1),
        (0, 2, 1, 2),
        (0, 0, 0, 1),
    ] {
        req.region = Some(rect(x, y, w, h));
        assert!(matches!(
            prepare(path, &req),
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
    #[cfg(feature = "benchmarks")]
    orientation: u8,
    width: u32,
    height: u32,
    red: Option<Vec<u8>>,
}

#[test]
fn still_formats_and_upright_crops() {
    let cases: Vec<Case> = serde_json::from_str(include_str!("fixtures/cases.json")).unwrap();
    for case in cases {
        let path = format!("tests/fixtures/{}", case.file);
        let mut req = image_request(20, 20);
        req.limits.max_bytes = 256;
        let whole = prepare(&path, &req).unwrap();
        assert_eq!(
            (whole.view.width, whole.view.height),
            (case.width, case.height)
        );
        // The tiny upright WebP fits as-is; rendered images need PNG to fit 256 bytes.
        let all = if whole.view.format == Format::Webp {
            let mut decoder = image_webp::WebPDecoder::new(Cursor::new(whole.bytes)).unwrap();
            let mut pixels = vec![0; decoder.output_buffer_size().unwrap()];
            decoder.read_image(&mut pixels).unwrap();
            pixels
        } else {
            pixels(&whole.bytes)
        };
        #[cfg(feature = "benchmarks")]
        let decoded = {
            use glance::benchmark::{Inspection, inspect};
            let bytes = fs::read(&path).unwrap();
            let Inspection::Ready(meta) = inspect(&bytes, bytes.len()).unwrap() else {
                panic!("incomplete fixture");
            };
            assert_eq!(meta.orientation, case.orientation);
            let decoded = decode(&path).unwrap();
            assert_eq!(pixels(&decoded.prepare(&req).unwrap().bytes), all);
            decoded
        };
        if let Some(red) = &case.red {
            assert_eq!(all.iter().step_by(3).copied().collect::<Vec<_>>(), *red);
        }
        for x in 0..3 {
            req.region = Some(rect(x, 1, 1, 2));
            let crop = prepare(&path, &req).unwrap();
            #[cfg(feature = "benchmarks")]
            assert_eq!(crop.bytes, decoded.prepare(&req).unwrap().bytes);
            let expected: Vec<u8> = (1..=2)
                .flat_map(|y| {
                    let i = (y * case.width + x) as usize * 3;
                    &all[i..i + 3]
                })
                .copied()
                .collect();
            assert_eq!(pixels(&crop.bytes), expected);
        }
    }
}

#[test]
fn overview_and_crop_use_the_upright_original() {
    let path = "tests/fixtures/screen.png";
    let mut req = image_request(1280, 720);
    let overview = prepare(path, &req).unwrap();
    let region = rect(1200, 300, 720, 480);
    assert_eq!((overview.view.width, overview.view.height), (1280, 720));
    req.region = Some(region);
    let crop = prepare(path, &req).unwrap();
    assert_eq!(crop.view.source_rect, region);
    let expected = pixels(&std::fs::read("tests/fixtures/screen.png").unwrap());
    for (y, row) in pixels(&crop.bytes).chunks_exact(720 * 3).enumerate() {
        let i = ((300 + y) * 3840 + 1200) * 3;
        assert_eq!(row, &expected[i..i + row.len()]);
    }
    #[cfg(feature = "benchmarks")]
    {
        assert_eq!(
            to_original_region(&overview.view, rect(400, 100, 240, 160)).unwrap(),
            region
        );
        req.limits.max_width = 301;
        let reduced = prepare(path, &req).unwrap().view;
        assert_eq!(
            to_original_region(&reduced, rect(1, 1, 1, 1)).unwrap(),
            rect(1202, 302, 3, 3)
        );
    }
}

#[test]
fn fractional_area_depth_transparency_and_format_selection() {
    let alpha = "tests/fixtures/alpha.png";
    let mut req = image_request(2, 1);
    assert_eq!(
        pixels(&prepare(alpha, &req).unwrap().bytes),
        [0, 0, 255, 85, 0, 170, 85, 255]
    );
    let gray = "tests/fixtures/gray16.png";
    assert_eq!(pixels(&prepare(gray, &req).unwrap().bytes), [0, 86, 171, 0]);
    let interlaced = "tests/fixtures/interlaced.png";
    assert_eq!(pixels(&prepare(interlaced, &req).unwrap().bytes), [7, 9]);
    let webp = "tests/fixtures/grid.webp";
    req = image_request(5, 3);
    let image = prepare(webp, &req).unwrap();
    assert_eq!(image.bytes, fs::read(webp).unwrap());
    req.limits.max_width = 4;
    assert_eq!(prepare(webp, &req).unwrap().view.format, Format::Png);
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
        let input = TempImage::new(&jpeg);
        #[cfg(feature = "benchmarks")]
        let original = decode(&input.0).unwrap();

        for (n, scale) in [(1, Eighth), (2, Quarter), (3, ThreeEighths), (4, Half)] {
            let mut req = image_request(n * 4, n * 2);
            req.limits.max_bytes = 580; // Inspect the rendered samples via PNG.
            let overview = prepare(&input.0, &req).unwrap();
            let mut decoder = JpegDecoder::new(ZCursor::new(&jpeg));
            let mut expected = vec![0; (n * 4 * n * 2 * 3) as usize];
            decoder.decode_scaled_into(scale, &mut expected).unwrap();
            assert_eq!(pixels(&overview.bytes), expected);
            assert_eq!(
                (overview.view.source_width, overview.view.source_height),
                (32, 16)
            );
            assert_eq!((overview.view.width, overview.view.height), (n * 4, n * 2));

            let region = rect(8, 8, 16, 8);
            #[cfg(feature = "benchmarks")]
            assert_eq!(
                to_original_region(&overview.view, rect(n, n, 2 * n, n)).unwrap(),
                region
            );
            req.region = Some(region);
            let crop = prepare(&input.0, &req).unwrap();
            assert_eq!(crop.view.source_rect, region);
            #[cfg(feature = "benchmarks")]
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
    let input = TempImage::new(&jpeg);
    let mut request = image_request(2, 2);
    request.limits.max_bytes = 256;
    let overview = prepare(&input.0, &request).unwrap();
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
    let input = TempImage::new(&png);
    let mut req = image_request(3, 1);
    assert_eq!(prepare(&input.0, &req).unwrap().bytes, png);
    req.region = Some(rect(0, 0, 2, 1));
    let crop = prepare(&input.0, &req).unwrap();
    assert_eq!(pixels(&crop.bytes), [1, 2, 3, 4]);
    #[cfg(feature = "benchmarks")]
    {
        let decoded = decode(&input.0).unwrap();
        assert_eq!(crop.bytes, decoded.prepare(&req).unwrap().bytes);
        req.region = None;
        assert_eq!(pixels(&decoded.prepare(&req).unwrap().bytes), samples);
    }
}

#[test]
fn jpeg_fallback_matches_the_encoder_for_grayscale_and_rgb() {
    use jpeg_encoder::{ColorType, Encoder};

    // Odd dimensions exercise partial JPEG blocks. Only the high byte of each
    // 16-bit PNG sample should reach the JPEG encoder.
    let (width, height) = (65, 49);
    for (color, layout) in [
        (png::ColorType::Grayscale, ColorType::Luma),
        (png::ColorType::Rgb, ColorType::Rgb),
    ] {
        let pixels: Vec<u8> = (0..width * height * color.samples() as u32)
            .flat_map(|i| ((i * i) as u16).to_be_bytes())
            .collect();
        let mut png = Vec::new();
        let mut encoder = png::Encoder::new(&mut png, width, height);
        encoder.set_color(color);
        encoder.set_depth(png::BitDepth::Sixteen);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&pixels)
            .unwrap();
        let file = TempImage::new(&png);
        let samples: Vec<_> = pixels.iter().step_by(2).copied().collect();
        let mut req = image_request(width, height);
        for quality in [80, 70, 55, 40] {
            let mut expected = Vec::new();
            Encoder::new(&mut expected, quality)
                .encode(&samples, width as u16, height as u16, layout)
                .unwrap();
            req.limits.max_bytes = expected.len();
            let image = prepare(&file.0, &req).unwrap();
            assert_eq!(image.view.format, Format::Jpeg);
            assert_eq!(image.bytes, expected);
        }
    }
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
    let file = TempImage::new(&input);
    let mut req: Request =
        serde_json::from_str(r#"{"limits":{"maxWidth":63,"maxHeight":64,"maxBytes":3000}}"#)
            .unwrap();
    let first = prepare(&file.0, &req).unwrap();
    assert_eq!(first.view.format, Format::Jpeg);
    assert_eq!((first.view.width, first.view.height), (63, 63));
    req.limits.max_bytes = first.bytes.len() - 1;
    let retry = prepare(&file.0, &req).unwrap();
    assert_eq!(retry.view.format, Format::Jpeg);
    assert_eq!((retry.view.width, retry.view.height), (63, 63));
    assert!(retry.bytes.len() <= req.limits.max_bytes);
    req.limits.max_bytes = 1000;
    let small = prepare(&file.0, &req).unwrap();
    assert!(small.bytes.len() <= req.limits.max_bytes);
    assert!(small.view.width < 63);
    assert_eq!(small.view.width, small.view.height);
    assert_eq!(small.view.source_rect.width, 64);
    #[cfg(feature = "benchmarks")]
    {
        use glance::benchmark::compatible;
        assert_eq!(
            decode(&file.0).unwrap().prepare(&req).unwrap().bytes,
            small.bytes
        );
        for (image, budget) in [(&retry, first.bytes.len() - 1), (&small, 1000)] {
            req.limits.max_bytes = budget;
            assert!(compatible(&image.view, image.bytes.len(), "v1", "v1", &req));
            req.limits.max_bytes = 3000;
            assert!(!compatible(
                &image.view,
                image.bytes.len(),
                "v1",
                "v1",
                &req
            ));
        }
    }
    req.limits.max_bytes = 60; // Above the header check, but cannot fit even 1 × 1.
    assert!(matches!(prepare(&file.0, &req), Err(Error::Constraints(_))));
}

#[test]
fn downscaled_overview_maps_back_to_upright_original_pixels() {
    let path = "tests/fixtures/exif-6.png";
    let direct = prepare(path, &image_request(2, 3)).unwrap();
    let mut req = image_request(3, 5);
    req.limits.max_bytes = 103; // Balanced PNG fits at 2 × 3, not at 3 × 5.
    let smaller = prepare(path, &req).unwrap();
    assert_eq!((smaller.view.width, smaller.view.height), (2, 3));
    assert_eq!(pixels(&smaller.bytes), pixels(&direct.bytes));

    // One overview pixel covers six original pixels, not one averaged sample.
    let region = rect(1, 1, 2, 3);
    #[cfg(feature = "benchmarks")]
    assert_eq!(
        to_original_region(&smaller.view, rect(1, 1, 1, 1)).unwrap(),
        region
    );
    let crop = prepare(
        path,
        &Request {
            region: Some(region),
            ..req
        },
    )
    .unwrap();
    assert_eq!(crop.view.format, Format::Png);
    assert_eq!((crop.view.width, crop.view.height), (2, 3));
    let red: Vec<_> = pixels(&crop.bytes).into_iter().step_by(3).collect();
    assert_eq!(red, [7, 2, 8, 3, 9, 4]);
}

fn jpeg_with_thumbnail() -> Vec<u8> {
    let mut jpeg = include_bytes!("fixtures/baseline.jpg").to_vec();
    // Simulate an embedded thumbnail's end marker before the first scan.
    jpeg.splice(2..2, [0xff, 0xef, 0, 4, 0xff, 0xd9]);
    jpeg
}

#[test]
fn jpeg_trailers_do_not_count_toward_the_output_budget() {
    let jpeg = jpeg_with_thumbnail();
    let mut req = image_request(5, 3);
    req.limits.max_bytes = jpeg.len();
    for trailer in [
        b"\0".as_slice(),
        b"Image_UTC_Data\0SEFH\0SEFT",
        b"extra\xff\xd9data",
    ] {
        let file = [jpeg.as_slice(), trailer].concat();
        let input = TempImage::new(&file);
        let image = prepare(&input.0, &req).unwrap();
        assert_eq!(image.bytes, jpeg);
        let mut tighter = req.clone();
        tighter.limits.max_bytes -= 1;
        #[cfg(feature = "benchmarks")]
        {
            use glance::benchmark::compatible;
            let len = image.bytes.len();
            assert!(compatible(&image.view, len, "v1", "v1", &req));
            assert!(!compatible(&image.view, len, "v1", "v2", &req));
            assert!(!compatible(&image.view, len, "v1", "v1", &tighter));
        }
        let reencoded = prepare(&input.0, &tighter).unwrap();
        assert_eq!(reencoded.view.format, Format::Jpeg);
        assert!(reencoded.bytes.len() <= tighter.limits.max_bytes);
    }
}

#[test]
fn jpeg_trailers_preserve_progressive_scans() {
    let jpeg = include_bytes!("fixtures/progressive.jpg");
    let file = [jpeg.as_slice(), &[0; 8192]].concat();
    let input = TempImage::new(&file);
    let req = image_request(2, 2);
    let expected = prepare("tests/fixtures/progressive.jpg", &req).unwrap();
    assert_eq!(expected.view.format, Format::Jpeg);
    assert_eq!(prepare(&input.0, &req).unwrap().bytes, expected.bytes);
    #[cfg(feature = "benchmarks")]
    assert_eq!(
        decode(&input.0).unwrap().prepare(&req).unwrap().bytes,
        expected.bytes
    );
}

#[test]
fn jpeg_requires_the_primary_image_end_marker() {
    let jpeg = jpeg_with_thumbnail();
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
        let input = TempImage::new(&file);
        assert!(matches!(
            prepare(&input.0, &image_request(5, 3)),
            Err(Error::Corrupt)
        ));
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
    let mut baseline = include_bytes!("fixtures/baseline.jpg").to_vec();
    resize_header(&mut baseline, 12901, 22870);
    let input = TempImage::new(&baseline);
    #[cfg(feature = "benchmarks")]
    assert!(matches!(decode(&input.0), Err(Error::Resource(_))));
    assert!(matches!(
        prepare(&input.0, &image_request(10000, 10000)),
        Err(Error::Resource(_))
    ));

    let check = |data: &[u8]| {
        let input = TempImage::new(data);
        assert!(matches!(
            prepare(&input.0, &image_request(2000, 2000)),
            Err(Error::Resource(_))
        ));
    };
    let mut progressive = include_bytes!("fixtures/progressive.jpg").to_vec();
    resize_header(&mut progressive, 12901, 22870);
    check(&progressive);

    // A baseline frame can still have one scan per component. It needs buffering.
    let mut split = baseline.clone();
    let sos = split.windows(2).position(|p| p == [0xff, 0xda]).unwrap();
    split.splice(sos + 2..sos + 11, [0, 8, 1, 1, 0]);
    check(&split);
    resize_header(&mut split, 9000, 9000);
    check(&split);
    resize_header(&mut baseline, 15001, 20000);
    check(&baseline);
}

#[test]
fn malformed_animated_and_resource_errors() {
    let request = image_request(5, 3);
    for path in ["animated.webp", "animated.png"] {
        assert!(matches!(
            prepare(format!("tests/fixtures/{path}"), &request),
            Err(Error::Unsupported)
        ));
    }
    let mut bytes = include_bytes!("fixtures/exif-1.png").to_vec();
    let truncated = TempImage::new(&bytes[..bytes.len() - 1]);
    assert!(matches!(
        prepare(&truncated.0, &request),
        Err(Error::Corrupt)
    ));
    let oversized = TempImage::new(&[]);
    File::options()
        .write(true)
        .open(&oversized.0)
        .unwrap()
        .set_len((128 << 20) + 1)
        .unwrap();
    assert!(matches!(
        prepare(&oversized.0, &request),
        Err(Error::Resource(_))
    ));
    bytes[16..20].copy_from_slice(&u32::MAX.to_be_bytes());
    let huge = TempImage::new(&bytes);
    assert!(matches!(
        prepare(&huge.0, &request),
        Err(Error::Resource(_))
    ));
}
