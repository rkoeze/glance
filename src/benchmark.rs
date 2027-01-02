//! Extra workloads for the offline benchmark, not part of the default build.
use crate::{PreparedImage, Rect, Request, Result, View, codec, render::Renderer};

pub use crate::inspect::{Inspection, Metadata, inspect};

#[cfg(not(target_arch = "wasm32"))]
pub fn decode(path: impl AsRef<std::path::Path>) -> Result<Decoded> {
    let (meta, bytes) = crate::read_image(path)?;
    decode_bytes(&meta, &bytes)
}

pub(crate) fn decode_bytes(meta: &Metadata, bytes: &[u8]) -> Result<Decoded> {
    meta.check_decode_budget(true)?;
    #[cfg(feature = "metrics")]
    crate::metrics::source_raster();
    let mut pixels = Vec::with_capacity(meta.stride() * meta.stored_height as usize);
    codec::rows(meta, bytes, |row| pixels.extend_from_slice(row))?;
    #[cfg(feature = "metrics")]
    crate::metrics::copied(pixels.len());
    Ok(Decoded {
        pixels,
        metadata: meta.clone(),
    })
}

/// Original samples, in stored row order. This object owns no encoded input.
pub struct Decoded {
    metadata: Metadata,
    pixels: Vec<u8>,
}

impl Decoded {
    #[cfg(target_arch = "wasm32")]
    pub(crate) fn metadata(&self) -> &Metadata {
        &self.metadata
    }

    pub fn prepare(&self, request: &Request) -> Result<PreparedImage> {
        let plan = self.metadata.plan(request, None)?;
        let mut render = Renderer::new(&self.metadata, plan);
        for row in self.pixels.chunks_exact(self.metadata.stride()) {
            render.push(row);
        }
        codec::encode(&self.metadata, render.finish(), plan)
    }
}

pub fn to_original_region(view: &View, rect: Rect) -> Result<Rect> {
    rect.validate(view.width, view.height)?;
    let map = |start: u32, len: u32, src: u32, dst: u32| {
        let first = start as u64 * src as u64 / dst as u64;
        let end = ((start + len) as u64 * src as u64).div_ceil(dst as u64);
        (first as u32, (end - first) as u32)
    };
    let src = view.source_rect;
    let (x, width) = map(rect.x, rect.width, src.width, view.width);
    let (y, height) = map(rect.y, rect.height, src.height, view.height);
    Ok(Rect {
        x: src.x + x,
        y: src.y + y,
        width,
        height,
    })
}

/// Versions identify the original content, not just the path.
pub fn compatible(
    view: &View,
    binary_len: usize,
    saved_version: &str,
    current_version: &str,
    request: &Request,
) -> bool {
    let rect = request
        .region
        .unwrap_or(Rect::full(view.source_width, view.source_height));
    !saved_version.is_empty()
        && saved_version == current_version
        && view.source_rect == rect
        && binary_len <= request.limits.max_bytes
        && match view.fallback_limits {
            Some(limits) => request.limits == limits,
            None => (view.width, view.height) == rect.fit(&request.limits),
        }
}
