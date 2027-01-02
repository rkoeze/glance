use crate::{Error, Format, Result};
use serde::Serialize;
use std::io::{BufRead, Cursor};
use zune_jpeg::{
    ImageInfo, JpegDecoder,
    zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions},
};

pub const MAX_FILE_BYTES: usize = 128 << 20;
pub const MAX_HEADER_BYTES: usize = 1 << 20;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Metadata {
    pub format: Format,
    pub encoded_len: usize,
    pub stored_width: u32,
    pub stored_height: u32,
    pub width: u32,
    pub height: u32,
    /// EXIF 1..=8; absent orientation means upright (1).
    pub orientation: u8,
    pub color: Option<&'static str>,
    pub bit_depth: Option<u8>,
    pub alpha: Option<bool>,
    pub interlaced: Option<bool>,
    pub progressive: Option<bool>,
    /// True when the codec can deliver final rows without buffering the frame.
    #[serde(skip)]
    pub(crate) scanline: bool,
    /// First entropy-coded byte, after any embedded thumbnails and the first SOS.
    #[serde(skip)]
    pub(crate) jpeg_scan_start: Option<usize>,
}

#[cfg(any(target_arch = "wasm32", feature = "benchmarks"))]
#[derive(Debug)]
pub enum Inspection {
    Ready(Metadata),
    NeedMore(usize),
}

/// No pixel decode. A readable header does not guarantee a decodable image.
#[cfg(any(target_arch = "wasm32", feature = "benchmarks"))]
pub fn inspect(prefix: &[u8], file_len: usize) -> Result<Inspection> {
    match checked_header(prefix, file_len) {
        Ok(info) => Ok(Inspection::Ready(info)),
        Err(Error::Corrupt) if prefix.len() < file_len => Ok(Inspection::NeedMore(
            (prefix.len() * 2)
                .clamp(4096, MAX_HEADER_BYTES)
                .min(file_len),
        )),
        Err(e) => Err(e),
    }
}

fn checked_header(prefix: &[u8], file_len: usize) -> Result<Metadata> {
    if file_len > MAX_FILE_BYTES {
        return Err(Error::Resource("encoded file exceeds 128 MiB"));
    }
    if prefix.len() > file_len || file_len == 0 {
        return Err(Error::Corrupt);
    }
    let bytes = &prefix[..prefix.len().min(MAX_HEADER_BYTES)];
    match header(bytes, file_len) {
        Err(Error::Corrupt) if bytes.len() == MAX_HEADER_BYTES && bytes.len() < file_len => {
            Err(Error::Resource("header exceeds 1 MiB"))
        }
        result => result,
    }
}

pub(crate) fn complete(bytes: &[u8]) -> Result<(Metadata, usize)> {
    let meta = checked_header(bytes, bytes.len())?;
    let len = meta.image_len(bytes, || bytes)?;
    Ok((meta, len))
}

impl Metadata {
    // Wasm normally needs only the tail. Ask for the full buffer only if the
    // JPEG might have a trailer. encoded_len always describes the input file.
    pub(crate) fn image_len<'a>(
        &self,
        tail: &[u8],
        full: impl FnOnce() -> &'a [u8],
    ) -> Result<usize> {
        if self.format == Format::Png && !tail.ends_with(b"\0\0\0\0IEND\xaeB\x60\x82") {
            return Err(Error::Corrupt);
        }
        if let Some(start) = self.jpeg_scan_start
            && !tail.ends_with(b"\xff\xd9")
        {
            return jpeg_image_len(full(), start);
        }
        Ok(self.encoded_len)
    }
}

// Follow the primary image's markers without decoding pixels. Between scans,
// skip length-delimited segments: their contents can contain FF D9 too.
fn jpeg_image_len(bytes: &[u8], start: usize) -> Result<usize> {
    let mut rest = bytes.get(start..).ok_or(Error::Corrupt)?;
    let mut in_scan = true;
    loop {
        if in_scan {
            rest.skip_until(0xff).map_err(|_| Error::Corrupt)?;
        } else {
            rest = rest.strip_prefix(&[0xff]).ok_or(Error::Corrupt)?;
        }
        while let Some(next) = rest.strip_prefix(&[0xff]) {
            rest = next; // Fill bytes before a marker.
        }
        let (&marker, next) = rest.split_first().ok_or(Error::Corrupt)?;
        rest = next;
        match marker {
            0xd9 => return Ok(bytes.len() - rest.len()),
            0x00 | 0xd0..=0xd7 if in_scan => continue, // Stuffed FF or restart.
            0x01 => continue,                          // Standalone TEM marker.
            0xc4 | 0xcc | 0xda..=0xfe => (), // Tables, scan headers, APP segments, comments.
            _ => return Err(Error::Corrupt),
        }
        let (size, _) = rest.split_first_chunk::<2>().ok_or(Error::Corrupt)?;
        let len = usize::from(u16::from_be_bytes(*size));
        if len < 2 {
            return Err(Error::Corrupt);
        }
        rest = rest.get(len..).ok_or(Error::Corrupt)?;
        in_scan = marker == 0xda; // Start of the next scan.
    }
}

pub(crate) fn png_reader(bytes: &[u8]) -> Result<png::Reader<Cursor<&[u8]>>> {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_ignore_text_chunk(true);
    decoder.set_ignore_iccp_chunk(true);
    decoder.set_transformations(png::Transformations::EXPAND);
    decoder.read_info().map_err(|_| Error::Corrupt)
}

pub(crate) type JpegReader<'a> = JpegDecoder<ZCursor<&'a [u8]>>;

pub(crate) fn jpeg_reader(bytes: &[u8]) -> Result<(JpegReader<'_>, ImageInfo, bool, usize)> {
    let options = DecoderOptions::default()
        .set_max_width(65535)
        .set_max_height(65535)
        .jpeg_set_out_colorspace(ColorSpace::RGB);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(bytes), options);
    decoder.decode_headers().map_err(|_| Error::Corrupt)?;
    let info = decoder.info().ok_or(Error::Corrupt)?;
    // zune buffers progressive and multi-scan JPEGs. decode_headers stops immediately
    // after the validated SOS header (length = 6 + 2 * components in this scan).
    // Only allow the larger limit if that scan contains every frame component.
    let end = decoder
        .inner_reader()
        .position()
        .map_err(|_| Error::Corrupt)? as usize;
    let len = 6 + 2 * info.components;
    let scanline = info.sof.is_sequential_dct()
        && info.pixel_density == 8
        && end
            .checked_sub(usize::from(len) + 2)
            .and_then(|start| bytes.get(start..end))
            .is_some_and(|sos| sos.starts_with(&[0xff, 0xda, 0, len, info.components]));
    Ok((decoder, info, scanline, end))
}

fn header(bytes: &[u8], file_len: usize) -> Result<Metadata> {
    if bytes.len() < 12 {
        return Err(Error::Corrupt);
    }
    let mut meta = Metadata {
        format: Format::Png,
        encoded_len: file_len,
        stored_width: 0,
        stored_height: 0,
        width: 0,
        height: 0,
        orientation: 1,
        color: None,
        bit_depth: Some(8),
        alpha: Some(false),
        interlaced: None,
        progressive: None,
        scanline: false,
        jpeg_scan_start: None,
    };
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        if bytes.len() < 33 || file_len < 57 {
            return Err(Error::Corrupt);
        }
        check_size(
            u32::from_be_bytes(bytes[16..20].try_into().unwrap()),
            u32::from_be_bytes(bytes[20..24].try_into().unwrap()),
            false,
        )?;
        let decoder = png_reader(bytes)?;
        let info = decoder.info();
        if info.animation_control.is_some() || info.frame_control.is_some() {
            return Err(Error::Unsupported);
        }
        use png::ColorType::*;
        meta.stored_width = info.width;
        meta.stored_height = info.height;
        meta.color = Some(match info.color_type {
            Grayscale | GrayscaleAlpha => "gray",
            Rgb | Rgba => "rgb",
            Indexed => "indexed",
        });
        meta.bit_depth = Some(info.bit_depth as u8);
        meta.alpha = Some(info.trns.is_some() || matches!(info.color_type, Rgba | GrayscaleAlpha));
        meta.interlaced = Some(info.interlaced);
        meta.scanline = !info.interlaced;
        meta.orientation = orientation(info.exif_metadata.as_deref())?;
    } else if bytes.starts_with(b"\xff\xd8") {
        let (decoder, info, scanline, start) = jpeg_reader(bytes)?;
        meta.jpeg_scan_start = Some(start);
        meta.scanline = scanline;
        meta.format = Format::Jpeg;
        meta.stored_width = info.width.into();
        meta.stored_height = info.height.into();
        meta.progressive = Some(info.sof.is_progressive());
        meta.bit_depth = Some(info.pixel_density);
        if info.pixel_density != 8 {
            return Err(Error::Unsupported);
        }
        meta.color = match decoder.input_colorspace() {
            Some(ColorSpace::Luma) => Some("gray"),
            Some(ColorSpace::RGB) => Some("rgb"),
            Some(ColorSpace::YCbCr) => Some("ycbcr"),
            Some(ColorSpace::CMYK) => Some("cmyk"),
            Some(ColorSpace::YCCK) => Some("ycck"),
            _ => None,
        };
        meta.orientation = orientation(info.exif_data.as_deref())?;
    } else if bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        if u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize != file_len - 8 {
            return Err(Error::Corrupt);
        }
        if bytes.len() < 20
            || u32::from_le_bytes(bytes[16..20].try_into().unwrap()) as usize > file_len - 20
        {
            return Err(Error::Corrupt);
        }
        if bytes.len() >= 21 && &bytes[12..16] == b"VP8X" && bytes[20] & 2 != 0 {
            return Err(Error::Unsupported);
        }
        let mut decoder =
            image_webp::WebPDecoder::new(Cursor::new(bytes)).map_err(|_| Error::Corrupt)?;
        if decoder.is_animated() {
            return Err(Error::Unsupported);
        }
        decoder.set_memory_limit(MAX_HEADER_BYTES);
        meta.format = Format::Webp;
        (meta.stored_width, meta.stored_height) = decoder.dimensions();
        meta.alpha = Some(decoder.has_alpha());
        meta.color = Some(if decoder.is_lossy() { "yuv" } else { "rgb" });
        meta.orientation = orientation(
            decoder
                .exif_metadata()
                .map_err(|_| Error::Corrupt)?
                .as_deref(),
        )?;
    } else {
        return Err(Error::Unsupported);
    }
    let (w, h) = (meta.stored_width, meta.stored_height);
    check_size(w, h, meta.format == Format::Jpeg && meta.scanline)?;
    (meta.width, meta.height) = if meta.orientation >= 5 {
        (h, w)
    } else {
        (w, h)
    };
    Ok(meta)
}

fn check_size(w: u32, h: u32, streaming_jpeg: bool) -> Result<()> {
    if w == 0 || h == 0 {
        return Err(Error::Corrupt);
    }
    if w.max(h) > 100_000 {
        return Err(Error::Resource("source exceeds 100000 pixels per side"));
    }
    let pixels = u64::from(w) * u64::from(h);
    if pixels > 300_000_000 || (pixels > 100_000_000 && !streaming_jpeg) {
        return Err(Error::Resource(
            "source exceeds 100 MP (300 MP for single-scan JPEG)",
        ));
    }
    Ok(())
}

// Only IFD0's inline SHORT orientation matters; do not follow arbitrary TIFF subdirectories.
fn orientation(exif: Option<&[u8]>) -> Result<u8> {
    let Some(data) = exif else { return Ok(1) };
    let data = data.strip_prefix(b"Exif\0\0").unwrap_or(data);
    let little = match data.get(..4) {
        Some(b"II*\0") => true,
        Some(b"MM\0*") => false,
        _ => return Err(Error::Corrupt),
    };
    let short = |b: &[u8]| {
        if little {
            u16::from_le_bytes([b[0], b[1]])
        } else {
            u16::from_be_bytes([b[0], b[1]])
        }
    };
    let long = |b: &[u8]| {
        if little {
            u32::from_le_bytes(b[..4].try_into().unwrap())
        } else {
            u32::from_be_bytes(b[..4].try_into().unwrap())
        }
    };
    let offset = long(data.get(4..8).ok_or(Error::Corrupt)?) as usize;
    let dir = data
        .get(offset..)
        .filter(|d| d.len() >= 2)
        .ok_or(Error::Corrupt)?;
    let entries = dir
        .get(2..2 + short(dir) as usize * 12)
        .ok_or(Error::Corrupt)?;
    for tag in entries.chunks_exact(12) {
        if short(tag) == 0x112 {
            let value = short(&tag[8..]);
            if short(&tag[2..]) != 3 || long(&tag[4..]) != 1 || !(1..=8).contains(&value) {
                return Err(Error::Corrupt);
            }
            return Ok(value as u8);
        }
    }
    Ok(1)
}
