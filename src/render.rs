use crate::{Format, Metadata, Plan, Rect};

// Stored -> upright pixel coordinates (EXIF 6 and 8 are each other's inverse).
fn orient(o: u8, w: u32, h: u32, x: u32, y: u32) -> (u32, u32) {
    match o {
        2 => (w - 1 - x, y),
        3 => (w - 1 - x, h - 1 - y),
        4 => (x, h - 1 - y),
        5 => (y, x),
        6 => (h - 1 - y, x),
        7 => (h - 1 - y, w - 1 - x),
        8 => (y, w - 1 - x),
        _ => (x, y),
    }
}

impl Metadata {
    pub(crate) fn channels(&self) -> usize {
        let gray = self.format == Format::Png && self.color == Some("gray");
        (if gray { 1 } else { 3 }) + usize::from(self.alpha == Some(true))
    }

    pub(crate) fn sample_size(&self) -> usize {
        if self.bit_depth == Some(16) { 2 } else { 1 }
    }

    pub(crate) fn stride(&self) -> usize {
        self.stored_width as usize * self.channels() * self.sample_size()
    }

    fn stored_rect(&self, r: Rect) -> Rect {
        let inverse = match self.orientation {
            6 => 8,
            8 => 6,
            o => o,
        };
        let (x, y) = orient(inverse, self.width, self.height, r.x, r.y);
        let (end_x, end_y) = orient(
            inverse,
            self.width,
            self.height,
            r.x + r.width - 1,
            r.y + r.height - 1,
        );
        Rect {
            x: x.min(end_x),
            y: y.min(end_y),
            width: x.abs_diff(end_x) + 1,
            height: y.abs_diff(end_y) + 1,
        }
    }
}

/// Crop and average in stored row order, orient only when writing the output.
/// Even a transposed image needs only one scanline of accumulators.
pub(crate) struct Renderer {
    rect: Rect,
    width: u32,
    height: u32,
    orientation: u8,
    channels: usize,
    sample_size: usize,
    row: u32,
    sums: Vec<[u64; 4]>,
    pixels: Vec<u8>,
}

impl Renderer {
    pub(crate) fn new(meta: &Metadata, plan: Plan) -> Self {
        let rect = meta.stored_rect(plan.source_rect);
        let (width, height) = if meta.orientation >= 5 {
            (plan.height, plan.width)
        } else {
            (plan.width, plan.height)
        };
        #[cfg(feature = "metrics")]
        if (width, height) == (meta.stored_width, meta.stored_height) {
            crate::metrics::source_raster();
        }
        Self::for_rect(meta, rect, width, height, meta.orientation)
    }

    // The rendered buffer is already cropped and upright. Do not reapply EXIF.
    pub(crate) fn shrink(
        meta: &Metadata,
        pixels: &[u8],
        from: Plan,
        width: u32,
        height: u32,
    ) -> Vec<u8> {
        let rect = Rect::full(from.width, from.height);
        let mut render = Self::for_rect(meta, rect, width, height, 1);
        let stride = from.width as usize * meta.channels() * meta.sample_size();
        for row in pixels.chunks_exact(stride) {
            render.push(row);
        }
        render.finish()
    }

    fn for_rect(meta: &Metadata, rect: Rect, width: u32, height: u32, orientation: u8) -> Self {
        let channels = meta.channels();
        let sample_size = meta.sample_size();
        let scaled = (width, height) != (rect.width, rect.height);
        Self {
            rect,
            width,
            height,
            orientation,
            channels,
            sample_size,
            row: 0,
            sums: if scaled {
                vec![[0; 4]; width as usize]
            } else {
                Vec::new()
            },
            pixels: vec![0; width as usize * height as usize * channels * sample_size],
        }
    }

    fn offset(&self, x: u32, y: u32) -> usize {
        let (x, y) = orient(self.orientation, self.width, self.height, x, y);
        let stride = if self.orientation >= 5 {
            self.height
        } else {
            self.width
        };
        (y * stride + x) as usize * self.channels * self.sample_size
    }

    pub(crate) fn push(&mut self, row: &[u8]) {
        let r = self.rect;
        let y = self.row;
        self.row += 1;
        if y < r.y || y >= r.y + r.height {
            return;
        }
        let y = y - r.y;
        let bpp = self.channels * self.sample_size;
        let row = &row[r.x as usize * bpp..(r.x + r.width) as usize * bpp];
        if self.sums.is_empty() {
            if matches!(self.orientation, 1 | 4) {
                let i = self.offset(0, y);
                self.pixels[i..i + row.len()].copy_from_slice(row);
            } else {
                for (x, pixel) in row.chunks_exact(bpp).enumerate() {
                    let i = self.offset(x as u32, y);
                    self.pixels[i..i + bpp].copy_from_slice(pixel);
                }
            }
            #[cfg(feature = "metrics")]
            crate::metrics::copied(row.len());
            return;
        }

        self.filter_row(row, y, 1, 1);
    }

    // A reduced JPEG sample spans d/n original pixels. Use the exact ratio, not
    // the rounded-up decoded dimensions: the last row and column may be partial.
    pub(crate) fn filter_row(&mut self, row: &[u8], y: u32, n: u32, d: u32) {
        let src_h = u64::from(self.height * d);
        let dst_h = u64::from(self.rect.height * n);
        let dst_w = self.rect.width * n;
        let mut top = u64::from(y) * src_h;
        let bottom = (top + src_h).min(u64::from(self.height) * dst_h);
        while top < bottom {
            let dy = top / dst_h;
            let boundary = (dy + 1) * dst_h;
            let end = boundary.min(bottom);
            self.accumulate(row, end - top, self.width * d, dst_w);
            if end == boundary {
                self.flush(dy as u32, u64::from(dst_w) * dst_h);
            }
            top = end;
        }
    }

    fn accumulate(&mut self, row: &[u8], weight_y: u64, src_w: u32, dst_w: u32) {
        let mut x = 0;
        let mut remaining = dst_w;
        let channels = self.channels;
        let alpha = channels.is_multiple_of(2);
        let mut samples = [0u64; 4];
        for pixel in row.chunks_exact(channels * self.sample_size) {
            for (v, bytes) in samples.iter_mut().zip(pixel.chunks_exact(self.sample_size)) {
                *v = if self.sample_size == 1 {
                    bytes[0] as u64
                } else {
                    u16::from_be_bytes([bytes[0], bytes[1]]) as u64
                };
            }
            // Premultiply before averaging so transparent colors cannot bleed.
            if alpha {
                let a = samples[channels - 1];
                for v in &mut samples[..channels - 1] {
                    *v *= a;
                }
            }
            let mut left = src_w;
            while left > 0 {
                let overlap = remaining.min(left);
                let area = overlap as u64 * weight_y;
                for (sum, sample) in self.sums[x].iter_mut().zip(samples) {
                    *sum += sample * area;
                }
                left -= overlap;
                remaining -= overlap;
                if remaining == 0 {
                    remaining = dst_w;
                    x += 1;
                    if x == self.sums.len() {
                        return;
                    }
                }
            }
        }
    }

    fn flush(&mut self, y: u32, area: u64) {
        for x in 0..self.width {
            let i = self.offset(x, y);
            let sum = std::mem::take(&mut self.sums[x as usize]);
            for c in 0..self.channels {
                let divisor = if self.channels.is_multiple_of(2) && c < self.channels - 1 {
                    sum[self.channels - 1].max(1)
                } else {
                    area
                };
                let sample = (sum[c] + divisor / 2) / divisor;
                if self.sample_size == 1 {
                    self.pixels[i + c] = sample as u8;
                } else {
                    let j = i + c * 2;
                    self.pixels[j..j + 2].copy_from_slice(&(sample as u16).to_be_bytes());
                }
            }
        }
    }

    pub(crate) fn finish(self) -> Vec<u8> {
        self.pixels
    }
}
