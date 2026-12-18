# Glance

A Pi extension for agent-initiated image reads. With Node 22.19+ and Pi installed:

```sh
npm ci
pi -e ./extensions/pi-glance/index.ts
```

The model calls `read_image` with a filesystem path and a required intent:

```json
{"path":"building.jpg","intent":"fine_detail"}
```

Use `overview` for subjects, colors and layout (pi-images), or `fine_detail` for text and small features (Photon). Both use Pi Durable's precompiled WASM adapters and default limits: 2,000 × 2,000 pixels and 4.5 MiB of base64. Glance does not cache images, replace Pi's built-in `read`, or process prompt attachments. To offer only this tool, add `--tools read_image`.

Run `npm run check` and `npm test` locally. No model or credentials are needed.
