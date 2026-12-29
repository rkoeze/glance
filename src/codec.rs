use crate::{
    Decoded, Error, Format, Metadata, Plan, PreparedImage, Request, Result, inspect,
    render::Renderer,
};
use std::io::{self, Cursor, Write};
use zune_jpeg::{ScanlineReadStatus, ScanlineStatus};

pub(crate) fn prepare(
    meta: &Metadata,
    bytes: &[u8],
    plan: Plan,
    request: &Request,
) -> Result<PreparedImage<'static>> {
    let mut render = Renderer::new(meta, plan);
    rows(meta, bytes, |row| render.push(row))?;
    encode(meta, render.finish(), plan, request)
}

pub(crate) fn decode(meta: &Metadata, bytes: &[u8]) -> Result<Decoded> {
    meta.check_decode_budget(true)?;
    #[cfg(feature = "metrics")]
    crate::metrics::source_raster();
    let mut pixels = Vec::with_capacity(meta.stride() * meta.stored_height as usize);
    rows(meta, bytes, |row| pixels.extend_from_slice(row))?;
    #[cfg(feature = "metrics")]
    crate::metrics::copied(pixels.len());
    Ok(Decoded {
        pixels,
        metadata: meta.clone(),
    })
}

/// The scanline and retained-pixel paths share the same decoder and sample layout.
fn rows(meta: &Metadata, bytes: &[u8], mut push: impl FnMut(&[u8])) -> Result<()> {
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
                #[cfg(feature = "metrics")]
                crate::metrics::source_raster();
                let mut frame = vec![0; frame_len];
                reader.next_frame(&mut frame).map_err(|_| Error::Corrupt)?;
                for row in frame.chunks_exact(stride) {
                    push(row);
                }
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
            let (mut reader, _, scanline, _) = inspect::jpeg_reader(bytes)?;
            if scanline != meta.scanline
                || reader.dimensions() != Some((size.0 as usize, size.1 as usize))
            {
                return Err(Error::Corrupt);
            }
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
            #[cfg(feature = "metrics")]
            crate::metrics::source_raster();
            let mut frame = vec![0; frame_len];
            reader.read_image(&mut frame).map_err(|_| Error::Corrupt)?;
            for row in frame.chunks_exact(stride) {
                push(row);
            }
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

// Retry each quality against the same pixels. Do not discard alpha or overwrite
// the rendered buffer: we may still need it for a smaller PNG.
fn jpeg(out: &mut Output, meta: &Metadata, plan: Plan, pixels: &[u8]) -> bool {
    use jpeg_encoder::{ColorType, Encoder};
    let (Ok(w), Ok(h)) = (u16::try_from(plan.width), u16::try_from(plan.height)) else {
        return false;
    };
    let channels = meta.channels();
    let sample = meta.sample_size();
    let stride = channels * sample;
    if meta.alpha == Some(true)
        && pixels
            .chunks_exact(stride)
            .any(|pixel| pixel[stride - sample..].iter().any(|&a| a != 255))
    {
        return false;
    }

    let mut converted;
    let (samples, color) = match (channels, sample) {
        (1, 1) => (pixels, ColorType::Luma),
        (3, 1) => (pixels, ColorType::Rgb),
        (4, 1) => (pixels, ColorType::Rgba),
        _ => {
            // Grayscale with alpha, or big-endian 16-bit samples.
            let colors = if channels <= 2 { 1 } else { 3 };
            converted = Vec::with_capacity(pixels.len() / stride * colors);
            for pixel in pixels.chunks_exact(stride) {
                converted.extend(pixel[..colors * sample].iter().step_by(sample));
            }
            let color = if colors == 1 {
                ColorType::Luma
            } else {
                ColorType::Rgb
            };
            (converted.as_slice(), color)
        }
    };
    [80, 70, 55, 40]
        .into_iter()
        .any(|quality| out.attempt(|out| Encoder::new(out, quality).encode(samples, w, h, color)))
}

pub(crate) fn encode(
    meta: &Metadata,
    mut pixels: Vec<u8>,
    initial: Plan,
    request: &Request,
) -> Result<PreparedImage<'static>> {
    let limits = request.limits;
    let mut plan = initial;
    let mut out = Output {
        bytes: Vec::new(),
        limit: limits.max_bytes.min(crate::MAX_FILE_BYTES),
        over_limit: false,
    };
    let format = loop {
        if [png::Compression::Fast, png::Compression::Balanced]
            .into_iter()
            .any(|compression| out.attempt(|out| png(out, meta, plan, &pixels, compression)))
        {
            break Format::Png;
        }
        if !request.allow_lossy {
            return Err(Error::Constraints("lossless image exceeds the byte budget"));
        }
        if jpeg(&mut out, meta, plan, &pixels) {
            break Format::Jpeg;
        }

        // Strictly decrease the longest side, fitting the original region to
        // avoid accumulating aspect-ratio rounding errors across retries.
        let edge = plan.width.max(plan.height) * 3 / 4;
        if edge == 0 {
            return Err(Error::Constraints("no encoding fits the byte budget"));
        }
        let (width, height) = plan.source_rect.fit(&crate::Limits {
            max_width: edge,
            max_height: edge,
            ..limits
        });
        pixels = Renderer::shrink(meta, &pixels, plan, width, height);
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
    let fallback =
        format == Format::Jpeg || (plan.width, plan.height) != (initial.width, initial.height);
    Ok(PreparedImage {
        view: meta.view(plan, format, bytes.len(), fallback.then_some(limits)),
        bytes: bytes.into(),
    })
}
