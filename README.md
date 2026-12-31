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

The tool returns an image, a note with the original and returned dimensions, and structured `details`. Errors return text only. The extension doesn't replace Pi's built-in `read` or process prompt attachments. To offer only this tool, run `pi --tools read_image`.

Glance uses the active model's `inputLimits.images.resize` on each call. The defaults are 2000 × 2000 pixels and strictly less than 4.5 MiB of padded Base64 to avoid a second resize by Pi.

## Rust

```rust
use glance::{Limits, Rect, Request};

let source = glance::open("screen.png")?; // or glance::from_bytes(&bytes)?
let request = Request {
    region: None,
    limits: Limits { max_width: 1280, max_height: 720, max_bytes: 3_538_941 },
};
let overview = source.prepare(&request)?;
let region = overview.view.to_original_region(Rect { x: 400, y: 100, width: 240, height: 160 })?;
let crop = source.prepare(&Request { region: Some(region), ..request })?;
```

- `inspect(prefix, file_len)` returns metadata or `Inspection::NeedMore(total_prefix_length)` without decoding pixels.
- `prepare` borrows the original bytes when possible. Otherwise it renders without upscaling, preserving transparency. `max_bytes` is an inclusive binary limit on `prepared.bytes.len()`, not the file size. If nothing fits, it returns `Error::Constraints`.
- Use `source.decode()` to validate pixel decoding or retain pixels for repeated `decoded.prepare(&request)` calls. Use `prepared.into_owned()` to keep a result and `prepared.view.compatible(saved_version, current_version, &request)` to check reuse. Versions must identify content, not paths.

## Node

[bindings.ts](extensions/pi-glance/bindings.ts) exposes `inspectFile(path)`, `fromBytes(bytes)` and synchronous `withSource(path, request, use)`. Keep input buffers immutable and use camelCase request fields. Call `.free()` on owned sources, decoded images and prepared results. A source borrowed from `withSource` is valid only during the callback.

## Limits

Files are limited to 128 MiB, headers to 1 MiB and inputs to 100,000 pixels per side. The input limit is 100 MP, or 300 MP for 8-bit sequential JPEGs with all components in the first scan. Rendered outputs are limited to 32 MP. Full-frame decoding and retained pixels are limited to 68 MP and 256 MiB.

## Development

Run `npm ci`, then `npm run check && npm test` to test the shipped package. Try it with `pi -e ./extensions/pi-glance/index.ts`.

After Rust changes, rebuild with Rust 1.96.0 and include the regenerated `extensions/pi-glance/pkg/` files. CI checks that they match.

```sh
rustup target add wasm32-unknown-unknown
cargo install --locked wasm-bindgen-cli --version 0.2.130
npm run build
cargo test --release --locked --features metrics
npm run check && npm test
```
