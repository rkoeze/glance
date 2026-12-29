//! Prepare still images within caller-supplied limits. No global image cache.
mod codec;
mod inspect;
#[cfg(feature = "metrics")]
pub mod metrics;
mod render;
#[cfg(target_arch = "wasm32")]
mod wasm;

pub use inspect::{Inspection, MAX_FILE_BYTES, MAX_HEADER_BYTES, Metadata, inspect};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;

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
    pub max_bytes: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Request {
    pub region: Option<Rect>,
    pub limits: Limits,
    /// Permit JPEG encoding and further downsampling to meet the byte budget.
    #[serde(default, deserialize_with = "optional_bool")]
    pub allow_lossy: bool,
}

// JS callers can pass an explicit `undefined` instead of omitting the field.
fn optional_bool<'de, D: serde::Deserializer<'de>>(d: D) -> std::result::Result<bool, D::Error> {
    Ok(Option::<bool>::deserialize(d)?.unwrap_or_default())
}

#[derive(Clone, Copy)]
struct Plan {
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

#[derive(Debug, Serialize)]
pub struct PreparedImage<'a> {
    #[serde(skip)]
    pub bytes: Cow<'a, [u8]>,
    #[serde(flatten)]
    pub view: View,
}

impl PreparedImage<'_> {
    /// Detach from the source. Only borrowed passthrough bytes need to be copied.
    pub fn into_owned(self) -> PreparedImage<'static> {
        PreparedImage {
            bytes: Cow::Owned(self.bytes.into_owned()),
            view: self.view,
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct View {
    pub format: Format,
    pub width: u32,
    pub height: u32,
    pub source_width: u32,
    pub source_height: u32,
    pub source_rect: Rect,
    #[serde(skip)]
    binary_len: usize,
    // Only an opt-in fallback may have sacrificed detail to meet this budget.
    #[serde(skip)]
    fallback_limits: Option<Limits>,
}

impl View {
    pub fn to_original_region(&self, rect: Rect) -> Result<Rect> {
        rect.validate(self.width, self.height)?;
        let map = |start: u32, len: u32, src: u32, dst: u32| {
            let first = start as u64 * src as u64 / dst as u64;
            let end = ((start + len) as u64 * src as u64).div_ceil(dst as u64);
            (first as u32, (end - first) as u32)
        };
        let src = self.source_rect;
        let (x, width) = map(rect.x, rect.width, src.width, self.width);
        let (y, height) = map(rect.y, rect.height, src.height, self.height);
        Ok(Rect {
            x: src.x + x,
            y: src.y + y,
            width,
            height,
        })
    }

    /// Versions identify the original content, not just the path.
    pub fn compatible(
        &self,
        saved_version: &str,
        current_version: &str,
        request: &Request,
    ) -> bool {
        let rect = request
            .region
            .unwrap_or(Rect::full(self.source_width, self.source_height));
        !saved_version.is_empty()
            && saved_version == current_version
            && self.source_rect == rect
            && self.binary_len <= request.limits.max_bytes
            && match self.fallback_limits {
                Some(limits) => request.allow_lossy && request.limits == limits,
                None => (self.width, self.height) == rect.fit(&request.limits),
            }
    }
}

impl Metadata {
    fn view(
        &self,
        plan: Plan,
        format: Format,
        binary_len: usize,
        fallback_limits: Option<Limits>,
    ) -> View {
        View {
            format,
            width: plan.width,
            height: plan.height,
            source_width: self.width,
            source_height: self.height,
            source_rect: plan.source_rect,
            binary_len,
            fallback_limits,
        }
    }
}

#[derive(Debug)]
pub struct Source<'a> {
    metadata: Metadata,
    bytes: Cow<'a, [u8]>,
}

pub fn from_bytes(bytes: &[u8]) -> Result<Source<'_>> {
    let (metadata, len) = inspect::complete(bytes)?;
    Ok(Source {
        metadata,
        bytes: Cow::Borrowed(&bytes[..len]),
    })
}

#[cfg(not(target_arch = "wasm32"))]
pub fn open(path: impl AsRef<std::path::Path>) -> Result<Source<'static>> {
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
    Ok(Source {
        metadata,
        bytes: Cow::Owned(bytes),
    })
}

impl Source<'_> {
    pub fn metadata(&self) -> &Metadata {
        &self.metadata
    }

    pub fn prepare(&self, request: &Request) -> Result<PreparedImage<'_>> {
        let plan = self.metadata.plan(request, Some(self.bytes.len()))?;
        if plan.passthrough {
            return Ok(PreparedImage {
                view: self
                    .metadata
                    .view(plan, self.metadata.format, self.bytes.len(), None),
                bytes: Cow::Borrowed(&self.bytes),
            });
        }
        codec::prepare(&self.metadata, &self.bytes, plan, request)
    }

    pub fn decode(&self) -> Result<Decoded> {
        codec::decode(&self.metadata, &self.bytes)
    }
}

/// Original samples, in stored row order. This object owns no encoded input.
pub struct Decoded {
    metadata: Metadata,
    pixels: Vec<u8>,
}

impl Decoded {
    pub fn metadata(&self) -> &Metadata {
        &self.metadata
    }

    pub fn prepare(&self, request: &Request) -> Result<PreparedImage<'static>> {
        let plan = self.metadata.plan(request, None)?;
        let mut render = render::Renderer::new(&self.metadata, plan);
        for row in self.pixels.chunks_exact(self.metadata.stride()) {
            render.push(row);
        }
        codec::encode(&self.metadata, render.finish(), plan, request)
    }
}
