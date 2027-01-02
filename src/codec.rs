use crate::{
    Error, Format, Limits, Metadata, Plan, PreparedImage, Rect, Result, inspect, render::Renderer,
};
use jpeg_encoder::{Encoder, ImageBuffer, JpegColorType, rgb_to_ycbcr};
use std::io::{self, Cursor, Write};
use zune_jpeg::{JpegScale, ScanlineReadStatus, ScanlineStatus};

pub(crate) fn prepare(meta: &Metadata, bytes: &[u8], plan: Plan) -> Result<PreparedImage> {
    let pixels = match jpeg_overview(meta, bytes, plan)? {
        Some(pixels) => pixels,
        None => {
            let mut render = Renderer::new(meta, plan);
            rows(meta, bytes, |row| render.push(row))?;
            render.finish()
        }
    };
    encode(meta, pixels, plan)
}

fn jpeg_reader<'a>(meta: &Metadata, bytes: &'a [u8]) -> Result<inspect::JpegReader<'a>> {
    let (reader, _, scanline, _) = inspect::jpeg_reader(bytes)?;
    if scanline != meta.scanline
        || reader.dimensions() != Some((meta.stored_width as usize, meta.stored_height as usize))
    {
        return Err(Error::Corrupt);
    }
    Ok(reader)
}

// Reduced IDCT is for whole-image overviews only. Crops always use original samples.
fn jpeg_overview(meta: &Metadata, bytes: &[u8], plan: Plan) -> Result<Option<Vec<u8>>> {
    if meta.format != Format::Jpeg
        || plan.source_rect != Rect::full(meta.width, meta.height)
        || meta.width.min(meta.height) < 8
    {
        return Ok(None);
    }
    // Round up to the next eighth so the area filter never has to upscale.
    // For modest reductions the streaming decoder is cheaper than buffering planes.
    let eighths = (8 * plan.width.max(plan.height)).div_ceil(meta.width.max(meta.height));
    let scale = match eighths {
        1 => JpegScale::Eighth,
        2 => JpegScale::Quarter,
        3 => JpegScale::ThreeEighths,
        4 => JpegScale::Half,
        _ => return Ok(None),
    };
    let mut reader = jpeg_reader(meta, bytes)?;
    let Some((width, height)) = reader.scaled_dimensions(scale) else {
        return Ok(None);
    };
    // zune holds reduced component planes in addition to the packed RGB buffer.
    if width * height > 16_000_000 {
        return Ok(None);
    }
    #[cfg(feature = "metrics")]
    crate::metrics::decode();
    let mut pixels = vec![0; width * height * 3];
    reader
        .decode_scaled_into(scale, &mut pixels)
        .map_err(|_| Error::Corrupt)?;
    drop(reader);
    let n = scale.numerator() as u32;
    let d = scale.denominator() as u32;
    if meta.orientation == 1
        && (meta.width * n, meta.height * n) == (plan.width * d, plan.height * d)
    {
        return Ok(Some(pixels));
    }
    let mut render = Renderer::new(meta, plan);
    for (y, row) in pixels.chunks_exact(width * 3).enumerate() {
        render.filter_row(row, y as u32, n, d);
    }
    Ok(Some(render.finish()))
}

fn buffered_rows<T, E>(
    frame_len: usize,
    stride: usize,
    read: impl FnOnce(&mut [u8]) -> std::result::Result<T, E>,
    push: impl FnMut(&[u8]),
) -> Result<()> {
    #[cfg(feature = "metrics")]
    crate::metrics::source_raster();
    let mut frame = vec![0; frame_len];
    read(&mut frame).map_err(|_| Error::Corrupt)?;
    frame.chunks_exact(stride).for_each(push);
    Ok(())
}

pub(crate) fn rows(meta: &Metadata, bytes: &[u8], mut push: impl FnMut(&[u8])) -> Result<()> {
    #[cfg(feature = "metrics")]
    crate::metrics::decode();
    let stride = meta.stride();
    let size = (meta.stored_width, meta.stored_height);
    let frame_len = stride * size.1 as usize;
    match meta.format {
        Format::Png => {
            let mut reader = inspect::png_reader(bytes)?;
            if reader.info().size() != size
                || reader.output_line_size(size.0) != Some(stride)
                || reader.info().animation_control.is_some()
            {
                return Err(Error::Corrupt);
            }
            if reader.info().interlaced {
                buffered_rows(frame_len, stride, |frame| reader.next_frame(frame), push)?;
            } else {
                for _ in 0..size.1 {
                    let row = reader
                        .next_row()
                        .map_err(|_| Error::Corrupt)?
                        .ok_or(Error::Corrupt)?;
                    push(row.data());
                }
            }
            reader.finish().map_err(|_| Error::Corrupt)?;
        }
        Format::Jpeg => {
            let mut reader = jpeg_reader(meta, bytes)?;
            let mut session = reader.scanline_output();
            if session.start().map_err(|_| Error::Corrupt)? != ScanlineStatus::Ready
                || session.output_row_bytes() != Some(stride)
            {
                return Err(Error::Corrupt);
            }
            let mut row = vec![0; stride];
            for _ in 0..size.1 {
                if !matches!(
                    session.read_scanlines(&mut row, stride),
                    Ok(ScanlineReadStatus::RowsProcessed { rows: 1 })
                ) {
                    return Err(Error::Corrupt);
                }
                push(&row);
            }
            if session.finish().map_err(|_| Error::Corrupt)? != ScanlineStatus::Complete {
                return Err(Error::Corrupt);
            }
        }
        Format::Webp => {
            let mut reader =
                image_webp::WebPDecoder::new(Cursor::new(bytes)).map_err(|_| Error::Corrupt)?;
            if reader.is_animated()
                || reader.dimensions() != size
                || reader.output_buffer_size() != Some(frame_len)
            {
                return Err(Error::Corrupt);
            }
            buffered_rows(frame_len, stride, |frame| reader.read_image(frame), push)?;
        }
    }
    Ok(())
}

// Stop the encoder at the cap. No partial buffer leaves this module.
struct Output {
    bytes: Vec<u8>,
    limit: usize,
    over_limit: bool,
}

impl Output {
    fn attempt<E>(&mut self, encode: impl FnOnce(&mut Self) -> std::result::Result<(), E>) -> bool {
        self.bytes.clear();
        self.over_limit = false;
        #[cfg(feature = "metrics")]
        crate::metrics::encode();
        // The PNG stream can discard a failed chunk flush on drop and still write IEND.
        encode(self).is_ok() && !self.over_limit
    }
}

impl Write for Output {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.over_limit || buf.len() > self.limit - self.bytes.len() {
            self.over_limit = true;
            return Err(io::ErrorKind::WriteZero.into());
        }
        #[cfg(feature = "metrics")]
        crate::metrics::copied(buf.len());
        self.bytes.extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn png(
    out: &mut Output,
    meta: &Metadata,
    plan: Plan,
    pixels: &[u8],
    compression: png::Compression,
) -> std::result::Result<(), png::EncodingError> {
    let mut encoder = png::Encoder::new(out, plan.width, plan.height);
    encoder.set_color(match meta.channels() {
        1 => png::ColorType::Grayscale,
        2 => png::ColorType::GrayscaleAlpha,
        3 => png::ColorType::Rgb,
        _ => png::ColorType::Rgba,
    });
    if meta.sample_size() == 2 {
        encoder.set_depth(png::BitDepth::Sixteen);
    }
    encoder.set_compression(compression);
    let mut writer = encoder.write_header()?;
    let mut stream = writer.stream_writer()?;
    stream.write_all(pixels)?;
    stream.finish()?;
    writer.finish()
}

// Check the rendered region, not the source: a crop may exclude all transparency.
fn strip_opaque_alpha(layout: &mut Metadata, pixels: &mut Vec<u8>) {
    if layout.alpha != Some(true) {
        return;
    }
    let sample = layout.sample_size();
    let stride = layout.channels() * sample;
    let colors = stride - sample;
    if pixels
        .chunks_exact(stride)
        .any(|pixel| pixel[colors..].iter().any(|&a| a != 255))
    {
        return;
    }
    let mut dest = 0;
    for src in (0..pixels.len()).step_by(stride) {
        pixels.copy_within(src..src + colors, dest);
        dest += colors;
    }
    pixels.truncate(dest);
    layout.alpha = Some(false);
    #[cfg(feature = "metrics")]
    crate::metrics::copied(dest);
}

// Encoder::encode compiles a separate encoder for every supported input layout.
// Use one ImageBuffer type for both of Glance's opaque layouts instead.
#[derive(Clone, Copy)]
struct JpegPixels<'a> {
    samples: &'a [u8],
    width: u16,
    height: u16,
    channels: usize,
}

impl ImageBuffer for JpegPixels<'_> {
    fn width(&self) -> u16 {
        self.width
    }

    fn height(&self) -> u16 {
        self.height
    }

    fn get_jpeg_color_type(&self) -> JpegColorType {
        if self.channels == 1 {
            JpegColorType::Luma
        } else {
            JpegColorType::Ycbcr
        }
    }

    fn fill_buffers(&self, y: u16, buffers: &mut [Vec<u8>; 4]) {
        let stride = usize::from(self.width) * self.channels;
        let start = usize::from(y) * stride;
        let row = &self.samples[start..start + stride];
        if self.channels == 1 {
            buffers[0].extend_from_slice(row);
            return;
        }
        let (pixels, _) = row.as_chunks::<3>();
        for &[r, g, b] in pixels {
            let (y, cb, cr) = rgb_to_ycbcr(r, g, b);
            buffers[0].push(y);
            buffers[1].push(cb);
            buffers[2].push(cr);
        }
    }
}

fn jpeg(out: &mut Output, meta: &Metadata, plan: Plan, pixels: &[u8]) -> bool {
    if meta.alpha == Some(true) {
        return false;
    }
    let (Ok(width), Ok(height)) = (u16::try_from(plan.width), u16::try_from(plan.height)) else {
        return false;
    };
    let converted;
    let samples = if meta.sample_size() == 2 {
        // Take the high byte of each big-endian sample for JPEG only.
        converted = pixels.iter().step_by(2).copied().collect::<Vec<_>>();
        &converted[..]
    } else {
        pixels
    };
    let channels = meta.channels();
    if samples.len() != usize::from(width) * usize::from(height) * channels {
        return false;
    }
    let image = JpegPixels {
        samples,
        width,
        height,
        channels,
    };
    [80, 70, 55, 40]
        .into_iter()
        .any(|quality| out.attempt(|out| Encoder::new(out, quality).encode_image(image)))
}

pub(crate) fn encode(
    meta: &Metadata,
    mut pixels: Vec<u8>,
    mut plan: Plan,
) -> Result<PreparedImage> {
    let limits = plan.limits;
    let mut out = Output {
        bytes: Vec::new(),
        limit: limits.max_bytes.min(crate::MAX_FILE_BYTES),
        over_limit: false,
    };
    let jpeg_first = meta.format == Format::Jpeg;
    let mut layout = meta.clone();
    let format = loop {
        strip_opaque_alpha(&mut layout, &mut pixels);
        if jpeg_first && jpeg(&mut out, &layout, plan, &pixels) {
            break Format::Jpeg;
        }
        if [png::Compression::Fast, png::Compression::Balanced]
            .into_iter()
            .any(|compression| out.attempt(|out| png(out, &layout, plan, &pixels, compression)))
        {
            break Format::Png;
        }
        if !jpeg_first && jpeg(&mut out, &layout, plan, &pixels) {
            break Format::Jpeg;
        }

        // Strictly decrease the longest side, fitting the original region to
        // avoid accumulating aspect-ratio rounding errors across retries.
        let edge = plan.width.max(plan.height) * 3 / 4;
        if edge == 0 {
            return Err(Error::Constraints("no encoding fits the byte budget"));
        }
        let (width, height) = plan.source_rect.fit(&Limits {
            max_width: edge,
            max_height: edge,
            ..limits
        });
        pixels = Renderer::shrink(&layout, &pixels, plan, width, height);
        plan.width = width;
        plan.height = height;
    };

    let bytes = out.bytes;
    let (actual, image_len) = inspect::complete(&bytes)?;
    if image_len != bytes.len()
        || actual.format != format
        || actual.orientation != 1
        || (actual.width, actual.height) != (plan.width, plan.height)
        || actual.width > limits.max_width
        || actual.height > limits.max_height
        || bytes.len() > limits.max_bytes
    {
        return Err(Error::Constraints("encoder produced a noncompliant image"));
    }
    Ok(PreparedImage {
        view: meta.view(plan, format),
        bytes,
    })
}
