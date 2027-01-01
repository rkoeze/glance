# Glance

Prepare a still PNG, JPEG or WebP for an image-capable model. The Pi extension and native library use the [same Rust core](docs/architecture.svg). Processing is local, with no network requests or image cache.

## Install in Pi

With Pi and Node 22.19+:

```sh
pi install git:github.com/rkoeze/glance
```

Restart Pi or run `/reload`. The extension includes the compiled Wasm and [third-party notices](extensions/pi-glance/THIRD-PARTY.md). No build step is needed. Update with `pi update git:github.com/rkoeze/glance` and reload.

## Read an image

Ask Pi to use `read_image` with a path and an optional crop:

```json
{"path":"screen.png"}
{"path":"screen.png","region":{"x":1200,"y":300,"width":720,"height":480}}
```

Without `region`, you get the whole image, scaled down if needed. For a crop, count pixels from the top-left of the **full-size, upright original**, not the returned preview. Each call reopens the file and gets the full budget. Paths must resolve to regular files; symlinks are fine.

The tool returns an image, a note with the original and returned dimensions, and structured `details`. If the image or crop was downscaled, the note suggests reading a smaller region for more detail. Errors return text only. The extension doesn't replace Pi's built-in `read` or process prompt attachments. To offer only this tool, run `pi --tools read_image`.

Glance uses the active model's `inputLimits.images.resize` on each call. The defaults are 2000 × 2000 pixels and strictly less than 4.5 MiB of padded Base64 to avoid a second resize by Pi.

## Native Rust

Call `glance::prepare(path, &request)` for each image or crop. It opens the file and returns a `PreparedImage` with owned `bytes` and a `view` describing the output and its source rectangle.

```rust
use glance::{Limits, Rect, Request, prepare};

let request = Request {
    region: None,
    limits: Limits { max_width: 1280, max_height: 720, max_bytes: 3_538_941 },
};
let overview = prepare("screen.png", &request)?;
let crop = prepare("screen.png", &Request {
    region: Some(Rect { x: 1200, y: 300, width: 720, height: 480 }),
    ..request
})?;
```

`max_bytes` is an inclusive limit on encoded output, before Base64. When an upright original fits, Glance returns the file buffer without decoding pixels. Otherwise it renders without upscaling, preserves transparency and returns `Error::Constraints` if no encoding fits.

The Node worker and Wasm bindings are internal to the Pi extension. Wasm returns a plain `{ bytes, view }` object. Passthrough reuses the JavaScript buffer; only the inspection header needs to be freed.

## Limits

Files are limited to 128 MiB, headers to 1 MiB and inputs to 100,000 pixels per side. The input limit is 100 MP, or 300 MP for 8-bit sequential JPEGs with all components in the first scan. Rendered outputs are limited to 32 MP. Full-frame decodes are limited to 68 MP and 256 MiB.

## Development

Run `npm ci`, then `npm run check && npm test` to test the shipped package. Try it with `pi -e ./extensions/pi-glance/index.ts`.

After changes to Rust or `extensions/pi-glance/types.d.ts`, rebuild with Rust 1.96.0 and include the regenerated `extensions/pi-glance/pkg/` files. CI checks that they match.

```sh
rustup target add wasm32-unknown-unknown
cargo install --locked wasm-bindgen-cli --version 0.2.130
npm run build
cargo test --release --locked
cargo test --release --locked --features metrics
npm run check && npm test
```

The offline benchmark uses the opt-in `benchmarks` feature for header inspection, retained decoding, coordinate mapping and reuse checks. `metrics` adds instrumentation. Build their Wasm variants with `npm run build -- --benchmarks` and `npm run build -- --metrics`; both write under `target/`, not into the Pi package.
