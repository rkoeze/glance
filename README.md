# Glance

Prepare a still PNG, JPEG or WebP within pixel and byte limits. The [Rust and Node APIs](docs/architecture.svg) use the same Rust core. Processing is local, with no network requests or image cache.

Pass a local path, optional crop and output limits. Crop coordinates are pixels from the top-left of the **full-size, upright original**. Each call reopens the file. Paths must resolve to regular files; symlinks are fine.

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

## Node.js

Build the Node library as described below. From this checkout:

```js
import { prepare } from "glance";

const limits = { maxWidth: 1280, maxHeight: 720, maxBytes: 3_538_941 };
const overview = prepare("screen.png", { limits });
const crop = prepare("screen.png", {
  region: { x: 1200, y: 300, width: 720, height: 480 },
  limits,
});
```

`prepare` is synchronous. It reads the header and checks the request before reading the remaining bytes. It returns a plain `{ bytes: Uint8Array, view }` object, reusing the host buffer for passthrough. The view includes the output format and dimensions plus `sourceWidth`, `sourceHeight` and `sourceRect` in original pixels.

## Limits

Files are limited to 128 MiB, headers to 1 MiB and inputs to 100,000 pixels per side. The input limit is 100 MP, or 300 MP for 8-bit sequential JPEGs with all components in the first scan. Rendered outputs are limited to 32 MP. Full-frame decodes are limited to 68 MP and 256 MiB.

## Development

For native Rust, use Rust 1.96.0 and run:

```sh
cargo test --release --locked
cargo test --release --locked --features metrics
```

The Node build also needs Node 22.19+, the Wasm target and the matching `wasm-bindgen` CLI:

```sh
rustup target add wasm32-unknown-unknown
cargo install --locked wasm-bindgen-cli --version 0.2.130
npm ci
npm run build
npm run check && npm test
```

The build writes the standalone Node library to `target/node/`. Keep the entire directory together, including the [third-party notices](node/THIRD-PARTY.md). Its entry point is `bindings.js`. Rebuild after changing the Rust core, `src/wasm.d.ts` or the Node bindings.

The opt-in `benchmarks` feature enables header inspection, retained decoding, coordinate mapping and reuse checks. `metrics` adds instrumentation. Build the corresponding Wasm variants with `npm run build -- --benchmarks` and `npm run build -- --metrics`; they write to `target/benchmarks/` and `target/instrumented/` respectively.
