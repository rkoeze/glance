//! Independent RGB crop for the map release check. Bypass Glance's geometry,
//! rendering and encoding; use only the same JPEG codec and its stored rows.
use std::io::Write;
use zune_jpeg::{
    JpegDecoder, ScanlineReadStatus,
    zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions},
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let bytes = std::fs::read(args.next().expect("original JPEG path"))?;
    let [x, y, w, h]: [usize; 4] = args
        .map(|s| s.parse().unwrap())
        .collect::<Vec<_>>()
        .try_into()
        .expect("x y width height");
    let options = DecoderOptions::default()
        .set_max_width(12901)
        .set_max_height(22870)
        .jpeg_set_out_colorspace(ColorSpace::RGB);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(&bytes), options);
    decoder.decode_headers()?;
    assert_eq!(decoder.dimensions(), Some((12901, 22870)));
    assert!(x + w <= 12901 && y + h <= 22870);
    let stride = 12901 * 3;
    let mut row = vec![0; stride];
    let mut rows = decoder.scanline_output();
    let mut out = std::io::stdout().lock();
    for index in 0..y + h {
        assert_eq!(
            rows.read_scanlines(&mut row, stride)?,
            ScanlineReadStatus::RowsProcessed { rows: 1 }
        );
        if index >= y {
            out.write_all(&row[x * 3..(x + w) * 3])?;
        }
    }
    Ok(())
}
