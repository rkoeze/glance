//! Prepare still images within caller-supplied limits. No global image cache.
#[cfg(feature = "benchmarks")]
pub mod benchmark;
mod codec;
mod inspect;
#[cfg(feature = "metrics")]
pub mod metrics;
mod render;
#[cfg(target_arch = "wasm32")]
mod wasm;

use inspect::{MAX_FILE_BYTES, Metadata};
use serde::{Deserialize, Serialize};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("Unsupported image (expected still PNG, JPEG or WebP)")]
    Unsupported,
    #[error("Corrupt or incomplete image")]
    Corrupt,
    #[error(
        "Invalid region: use a nonempty rectangle inside the upright {width} × {height} original"
    )]
    InvalidRegion { width: u32, height: u32 },
    #[error("Image resource limit exceeded: {0}")]
    Resource(&'static str),
    #[error("Cannot satisfy output limits: {0}")]
    Constraints(&'static str),
    #[error("Could not read image: {0}")]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    Png,
    Jpeg,
    Webp,
}

/// A crop in pixels from the top-left of the upright original.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl Rect {
    fn full(width: u32, height: u32) -> Self {
        Self {
            x: 0,
            y: 0,
            width,
            height,
        }
    }

    fn validate(self, width: u32, height: u32) -> Result<()> {
        if self.width == 0
            || self.height == 0
            || self.width > width.saturating_sub(self.x)
            || self.height > height.saturating_sub(self.y)
        {
            return Err(Error::InvalidRegion { width, height });
        }
        Ok(())
    }

    // Compare ratios without floating point, round the non-limiting side to the nearest pixel.
    fn fit(self, limits: &Limits) -> (u32, u32) {
        let (w, h) = (self.width as u64, self.height as u64);
        let (mw, mh) = (
            w.min(limits.max_width as u64),
            h.min(limits.max_height as u64),
        );
        if mw * h <= mh * w {
            (mw as u32, ((h * mw + w / 2) / w).max(1) as u32)
        } else {
            (((w * mh + h / 2) / h).max(1) as u32, mh as u32)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Limits {
    pub max_width: u32,
    pub max_height: u32,
    /// Inclusive limit on the encoded image, before Base64.
    pub max_bytes: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Request {
    /// Omit the region to prepare the entire image.
    pub region: Option<Rect>,
    pub limits: Limits,
}

#[derive(Clone, Copy)]
struct Plan {
    limits: Limits,
    passthrough: bool,
    width: u32,
    height: u32,
    source_rect: Rect,
}

impl Metadata {
    fn plan(&self, request: &Request, original_len: Option<usize>) -> Result<Plan> {
        let limits = &request.limits;
        let full = Rect::full(self.width, self.height);
        let rect = request.region.unwrap_or(full);
        rect.validate(self.width, self.height)?;
        if limits.max_width == 0 || limits.max_height == 0 || limits.max_bytes == 0 {
            return Err(Error::Constraints(
                "dimensions and byte budget must be positive",
            ));
        }
        let (width, height) = rect.fit(limits);
        let passthrough = original_len.is_some_and(|len| len <= limits.max_bytes)
            && rect == full
            && self.orientation == 1
            && (width, height) == (self.width, self.height);
        if !passthrough {
            // PNG needs 57 bytes for the signature, IHDR, IDAT and IEND before
            // counting any image data. Our JPEG headers are larger.
            if limits.max_bytes <= 57 {
                return Err(Error::Constraints(
                    "byte budget cannot fit the image headers",
                ));
            }
            if u64::from(width) * u64::from(height) > 32_000_000 {
                return Err(Error::Resource("output raster exceeds 32 MP"));
            }
            if original_len.is_some() {
                self.check_decode_budget(false)?;
            }
        }
        Ok(Plan {
            limits: request.limits,
            passthrough,
            width,
            height,
            source_rect: rect,
        })
    }

    fn check_decode_budget(&self, retained: bool) -> Result<()> {
        let pixels = u64::from(self.width) * u64::from(self.height);
        let full_frame = retained || !self.scanline;
        if full_frame
            && (pixels > 68_000_000 || self.stride() * self.stored_height as usize > 256 << 20)
        {
            return Err(Error::Resource(
                "full-frame decode exceeds 68 MP or 256 MiB",
            ));
        }
        Ok(())
    }
}

/// Encoded image and the part of the upright original it represents.
#[derive(Debug)]
pub struct PreparedImage {
    pub bytes: Vec<u8>,
    pub view: View,
}

#[derive(Debug, Serialize)]
#[cfg_attr(
    all(target_arch = "wasm32", feature = "benchmarks"),
    derive(Deserialize)
)]
#[serde(rename_all = "camelCase")]
pub struct View {
    pub format: Format,
    pub width: u32,
    pub height: u32,
    pub source_width: u32,
    pub source_height: u32,
    pub source_rect: Rect,
    // Only the Wasm benchmark round-trips the view for reuse checks.
    #[cfg(feature = "benchmarks")]
    #[cfg_attr(not(target_arch = "wasm32"), serde(skip))]
    fallback_limits: Option<Limits>,
}

impl Metadata {
    fn view(&self, plan: Plan, format: Format) -> View {
        View {
            format,
            width: plan.width,
            height: plan.height,
            source_width: self.width,
            source_height: self.height,
            source_rect: plan.source_rect,
            // A different budget may allow a larger or higher-quality result.
            #[cfg(feature = "benchmarks")]
            fallback_limits: (!plan.passthrough
                && (format == Format::Jpeg
                    || (plan.width, plan.height) != plan.source_rect.fit(&plan.limits)))
            .then_some(plan.limits),
        }
    }
}

/// Prepare a still image or a crop in upright original pixels. The byte limit
/// applies to the encoded output before Base64. Reuse the file buffer if it fits.
#[cfg(not(target_arch = "wasm32"))]
pub fn prepare(path: impl AsRef<std::path::Path>, request: &Request) -> Result<PreparedImage> {
    let (meta, bytes) = read_image(path)?;
    let plan = meta.plan(request, Some(bytes.len()))?;
    if plan.passthrough {
        return Ok(PreparedImage {
            bytes,
            view: meta.view(plan, meta.format),
        });
    }
    codec::prepare(&meta, &bytes, plan)
}

#[cfg(not(target_arch = "wasm32"))]
fn read_image(path: impl AsRef<std::path::Path>) -> Result<(Metadata, Vec<u8>)> {
    use std::io::{self, Read};

    let mut options = std::fs::File::options();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // Reach the descriptor check even for a FIFO with no writer.
        options.custom_flags(libc::O_NONBLOCK);
    }
    let mut file = options.read(true).open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(
            io::Error::new(io::ErrorKind::InvalidInput, "expected a regular image file").into(),
        );
    }
    let len = metadata.len();
    if len > MAX_FILE_BYTES as u64 {
        return Err(Error::Resource("encoded file exceeds 128 MiB"));
    }
    let mut bytes = vec![0; len as usize];
    file.read_exact(&mut bytes)?;
    let (metadata, len) = inspect::complete(&bytes)?;
    bytes.truncate(len);
    Ok((metadata, bytes))
}
