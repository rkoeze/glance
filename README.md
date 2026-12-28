# Glance

Prepare a still PNG, JPEG or WebP for an image-capable model. The native Rust library and Pi's Node worker share the same Rust code. No model, API key, network or image cache is involved in processing a file.

File paths must resolve to regular files. Symlinks to regular files are supported; named pipes and devices are not. JPEGs must end with the `FF D9` marker. Glance rejects trailing data, including zero padding.

## Build and test

Use a current stable Rust toolchain and Node 22.19+:

```sh
rustup target add wasm32-unknown-unknown
cargo install --locked wasm-bindgen-cli --version 0.2.130
npm ci
npm run build                 # release Wasm + Node bindings in extensions/pi-glance/pkg/
cargo test --release --locked --features metrics
npm run check && npm test
pi -e ./extensions/pi-glance/index.ts
```

Run `npm run build` after changing Rust. The generated package is not checked in. The tool doesn't replace Pi's built-in `read` or process prompt attachments. To offer only this tool, add `--tools read_image`.

## Pi tool

```json
{"path":"screen.png"}
{"path":"screen.png","region":{"x":1200,"y":300,"width":720,"height":480}}
```

With just `path`, you get the whole image. Glance may scale it down to fit the model's limits, but it won't crop it.

Use `region` to read a rectangle from the full-size image after any automatic rotation. Starting at the top-left corner (0, 0), count `x` pixels to the right and `y` pixels down. Set `width` and `height` to the size of the rectangle in pixels.

For example, if the first call returns a 3840 × 2160 image at 1280 × 720, each dimension is one third of the original. A 240 × 160 rectangle at (400, 100) on that smaller copy corresponds to 720 × 480 at (1200, 300) in the file, as in the second call above.

The tool returns the image and a note with the original and returned dimensions. Structured diagnostics are in `details`. Errors contain no image. Every call reopens the file, including crops.

The extension resolves the active model's `inputLimits.images.resize` on each call. By default, images must fit within 2000 × 2000 pixels and stay strictly below 4.5 MiB of padded Base64 (at most 3,538,941 binary bytes). Pi may re-encode images at the exact Base64 limit. Glance can pass through PNG, JPEG or WebP unchanged when the image already meets the request. New JPEG encoding is opt-in: set the model's `resize.jpegQuality` (1–100). Omitting it allows JPEG passthrough but never new lossy compression.

## Native library

```rust
use glance::{Format, Limits, Rect, Request};

let source = glance::open("screen.png")?; // or glance::from_bytes(&bytes)?
let metadata = source.metadata().clone();
let request = Request {
    region: None,
    limits: Limits {
        max_width: 1280, max_height: 720, max_bytes: 3_538_941, // inclusive binary byte limit
        allowed_formats: vec![Format::Png],
    },
    jpeg_quality: None,
};
let overview = source.prepare(&request)?;
let region = overview.to_original_region(Rect { x: 400, y: 100, width: 240, height: 160 })?;
let crop = source.prepare(&Request { region: Some(region), ..request })?;
```

- `inspect(prefix, file_len)` returns owned metadata or `Inspection::NeedMore(total_prefix_length)`. Inspection does not decode pixels. Passthrough checks headers and container endings, not the compressed pixel stream; use `source.decode()` to validate pixel decoding.
- `source.plan(&request)` reports dimensions and the required operation. `prepare` plans internally. Passthrough borrows the source bytes unchanged, including metadata. Transforms normalize orientation and strip ancillary metadata, downsample with fractional area weights and preserve PNG precision and alpha. No upscaling or extra shrinking to meet a byte limit.
- Glance tries permitted encodings at the planned size: fast PNG, balanced PNG, then JPEG at exactly the supplied quality if permitted and opaque. WebP is passthrough-only for output. No compliant result means a typed error.
- `source.decode()` retains original samples for repeated `decoded.prepare(&request)` calls without retaining encoded bytes. To replay an existing result, keep it with a content version and check `prepared.compatible(saved_version, current_version, &request)`. A path alone isn't a version. Use `prepared.into_owned()` to detach it before dropping the source.
- Inspection is bounded at 1 MiB, files at 128 MiB, inputs at 100 MP and 100,000 pixels per side, and rendered outputs at 32 MP. The input ceiling rises to 300 MP **only for 8-bit sequential JPEGs with every component in the first scan**. These and noninterlaced PNGs feed scanlines to the renderer. Full-frame fallbacks and retained pixels have separate 68 MP / 256 MiB raster limits. These are not process RSS limits.

For Node, `extensions/pi-glance/bindings.ts` exposes `fromBytes`, `inspectFile` and synchronous `withSource`. Pass immutable input buffers, use camelCase request fields, and call `.free()` on owned sources, decoded images and prepared views. A source passed into `withSource` is borrowed only for the callback. The Pi worker transfers the host buffer back to the extension; Base64 is produced only at the tool boundary.

See the sibling `pi_benchmarks/docs/glance-v1.md` for the standalone 60-image benchmark and the separate 295 MP New York map release check. To try that map in Pi, set the active vision model's `inputLimits.images.resize.jpegQuality` to `80` for the overview. Reading the whole map via `source.decode()` remains over the retained-pixel limit; use `source.prepare()` for both views.
