# Glance

Prepare a still PNG, JPEG or WebP for an image-capable model. The native Rust library and Pi's Node worker share the same Rust code. No model, API key, network or image cache is involved in processing a file.

File paths must resolve to regular files. Symlinks to regular files are supported; named pipes and devices are not.

If a JPEG file doesn't end in `FF D9`, Glance follows the JPEG markers to find the end of the primary image. It skips trailing camera metadata or padding and rejects a missing end marker. `Metadata.encoded_len` still counts the whole file; only the returned image counts toward the output byte limit.

## Install in Pi

With Pi and Node 22.19+:

```sh
pi install git:github.com/rkoeze/glance
```

Restart Pi or run `/reload`, then ask an image-capable model to use `read_image` on a local file. The extension includes the compiled Wasm and Node bindings. No Rust toolchain or build step is needed. See [third-party notices](extensions/pi-glance/THIRD-PARTY.md).

To update, run `pi update git:github.com/rkoeze/glance` and reload. The tool doesn't replace Pi's built-in `read` or process prompt attachments. To offer only this tool, start Pi with `pi --tools read_image`.

## Development

From a local checkout, run `npm ci` and `npm run check && npm test` to test the shipped package. Try it with `pi -e ./extensions/pi-glance/index.ts`.

To rebuild after Rust changes, use Rust 1.96.0 and wasm-bindgen CLI 0.2.130 to match CI:

```sh
rustup target add wasm32-unknown-unknown
cargo install --locked wasm-bindgen-cli --version 0.2.130
npm run build
cargo test --release --locked --features metrics
npm run check && npm test
```

Include the regenerated `extensions/pi-glance/pkg/` files with Rust changes. CI rebuilds and compares them. The metrics build (`npm run build -- --metrics`) writes to `target/instrumented/` instead.

## Pi tool

```json
{"path":"screen.png"}
{"path":"screen.png","region":{"x":1200,"y":300,"width":720,"height":480}}
```

With just `path`, you get the whole image. Glance may scale it down to fit the model's limits, but it won't crop it.

Use `region` to read a rectangle from the full-size image after any automatic rotation. Starting at the top-left corner (0, 0), count `x` pixels to the right and `y` pixels down. Set `width` and `height` to the size of the rectangle in pixels.

For example, if the first call returns a 3840 × 2160 image at 1280 × 720, each dimension is one third of the original. A 240 × 160 rectangle at (400, 100) on that smaller copy corresponds to 720 × 480 at (1200, 300) in the file, as in the second call above.

Glance automatically chooses the encoding and size to fit the model's limits. If a detail is hard to see, request a smaller region. Each crop uses the original image and gets the full byte and dimension budget, even if the overview was compressed. A crop from a JPEG may itself be JPEG-compressed, even at original resolution.

The tool returns the image and a note with the original and returned dimensions. Structured diagnostics are in `details`. Errors contain no image. Every call reopens the file, including crops.

The extension reads the active model's width, height and byte limits from `inputLimits.images.resize` on each call. By default, images must fit within 2000 × 2000 pixels and stay strictly below 4.5 MiB of padded Base64 (at most 3,538,941 binary bytes). Pi may re-encode images at the exact Base64 limit.

## Native library

Prepare an overview, then read a detail from the original with the same limits:

```rust
use glance::{Limits, Rect, Request};

let source = glance::open("screen.png")?; // or glance::from_bytes(&bytes)?
let request = Request {
    region: None,
    limits: Limits {
        max_width: 1280, max_height: 720, max_bytes: 3_538_941, // inclusive binary byte limit
    },
};
let overview = source.prepare(&request)?;

// Map a selection in the returned overview back to original pixels.
let region = overview.view.to_original_region(Rect { x: 400, y: 100, width: 240, height: 160 })?;
let crop = source.prepare(&Request { region: Some(region), ..request })?;
```

- `inspect(prefix, file_len)` returns owned metadata or `Inspection::NeedMore(total_prefix_length)`. Inspection does not decode pixels. Passthrough checks headers and container endings, not the compressed pixel stream; use `source.decode()` to validate pixel decoding.
- `source.prepare(&request)` plans internally and borrows the original image bytes of an upright, in-bounds PNG, JPEG or WebP when no crop is needed. Otherwise it renders the requested region upright without upscaling. Read the actual dimensions from `prepared.view` and the byte count from `prepared.bytes.len()`.
- For whole JPEGs reduced to half size or smaller, Glance can decode at 1/8, 1/4, 3/8 or 1/2 resolution using a reduced inverse DCT. It uses fractional area averaging for any remaining resize, weighting partial edge blocks by their original coverage. Crops and `source.decode()` always use full-resolution samples, so a retained-pixel overview can differ slightly from a direct overview.
- When re-encoding a JPEG, Glance tries JPEG qualities 80, 70, 55 and 40 before fast and balanced PNG. PNG and WebP inputs try PNG first. Glance removes the alpha channel only when every rendered pixel is opaque. Otherwise it keeps transparency and skips JPEG. If nothing fits, Glance reduces the longest side to 75% and repeats the same order down to 1 × 1. If no encoding fits, it returns `Error::Constraints`, never partial bytes.
- `source.decode()` retains original samples for repeated `decoded.prepare(&request)` calls without retaining encoded bytes. To replay an existing result, keep it with a content version and check `prepared.view.compatible(saved_version, current_version, &request)`. A path alone isn't a version. A newly encoded JPEG or an extra downscale can only be reused with the same limits. Use `prepared.into_owned()` to detach it before dropping the source.
- Inspection is bounded at 1 MiB, files at 128 MiB, inputs at 100 MP and 100,000 pixels per side, and rendered outputs at 32 MP. The input ceiling rises to 300 MP **only for 8-bit sequential JPEGs with every component in the first scan**. Reduced JPEG decoding buffers at most 16 MP of intermediate pixels. Otherwise single-scan JPEGs and noninterlaced PNGs feed scanlines to the renderer. Full-frame fallbacks and retained pixels have separate 68 MP / 256 MiB raster limits. These are not process RSS limits.

For Node, `extensions/pi-glance/bindings.ts` exposes `inspectFile(path)`, `fromBytes(bytes)` and synchronous `withSource(path, request, use)`. `fromBytes` returns an owned source; `withSource` lends one only for the callback. Use `source.metadata().encodedLen` for the input byte count and `prepared.bytes.byteLength` for the output. Pass immutable input buffers, use camelCase request fields, and call `.free()` on owned sources, decoded images and prepared views. The Pi worker transfers the host buffer back to the extension; Base64 is produced only at the tool boundary.

See the sibling `pi_benchmarks/docs/glance-v1.md` for the standalone 60-image benchmark and the separate 295 MP New York map release check. Reading the whole map via `source.decode()` remains over the retained-pixel limit; use `source.prepare()` for both views.
