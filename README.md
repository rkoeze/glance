# Glance

Glance is an **image processing library for AI agent harnesses**. It crops, resizes and compresses images locally to fit a vision model’s pixel and byte limits.

A coding agent can inspect a screenshot of the whole desktop, then request a close-up of a terminal error. Glance crops from the original image, not the scaled-down preview, so the agent can read small text without sending the full-resolution screenshot to the model.

The [native Rust and WebAssembly APIs](docs/architecture.svg) support still PNG, JPEG and WebP images. Neither makes network requests or caches images. Crop coordinates are pixels from the top-left of the **full-size, upright original**.

## Native Rust

Call `glance::prepare(path, &request)` for each image or crop. Each call reopens the file and returns a `PreparedImage` with owned `bytes` and a `view` describing the output and its source rectangle. Paths must resolve to regular files; symlinks are fine.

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

## WebAssembly

The host supplies the encoded bytes. The [Wasm exports](src/wasm.rs) use `wasm-bindgen` and do not access the filesystem.

1. Call `inspect(prefix, fileLength)`. If `header.needed` is nonzero, free the header and repeat with that many bytes from the start of the image.
2. Once the header is ready, call `header.validate(request)` to reject invalid crops or limits before loading the rest.
3. Call `header.prepare(bytes, request)` with the complete input. The result is a plain `{ bytes, view }` object. Passthrough reuses the host buffer.
4. Free each header, including on errors. The result needs no cleanup.

The Wasm request uses `{ region?, limits: { maxWidth, maxHeight, maxBytes } }`. The view includes `format`, `width`, `height`, `sourceWidth`, `sourceHeight` and `sourceRect`.

## Limits

Files are limited to 128 MiB, headers to 1 MiB and inputs to 100,000 pixels per side. The input limit is 100 MP, or 300 MP for 8-bit sequential JPEGs with all components in the first scan. Rendered outputs are limited to 32 MP. Full-frame decodes are limited to 68 MP and 256 MiB.

## Development

Build and test with Rust 1.96.0:

```sh
cargo test --release --locked
cargo test --release --locked --features metrics
rustup target add wasm32-unknown-unknown
cargo build --release --locked --lib --target wasm32-unknown-unknown
```

Cargo writes `target/wasm32-unknown-unknown/release/glance.wasm`. To generate bindings for your host, use the `wasm-bindgen` CLI version pinned in [Cargo.toml](Cargo.toml). Include the [third-party notices](THIRD-PARTY.md) when distributing the module.

The opt-in `benchmarks` feature enables header inspection for native callers, retained decoding, coordinate mapping and reuse checks. `metrics` adds instrumentation.
