import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { PNG } from "pngjs";
import * as bindings from "../extensions/pi-glance/bindings.ts";
import { withHeader } from "../extensions/pi-glance/internal.ts";
import * as wasm from "../extensions/pi-glance/pkg/glance.js";

const { inspect } = wasm;

const fixture = (name: string) => readFileSync(`tests/fixtures/${name}`);
const requestFor = (maxWidth: number, maxHeight: number, maxBytes = 3_538_944): bindings.Request => ({
  limits: { maxWidth, maxHeight, maxBytes },
});

test("the shipped bindings expose only preparation and the Wasm header bridge", () => {
  assert.deepEqual(Object.keys(bindings), ["prepare"]);
  assert.deepEqual(Object.keys(wasm).sort(), ["Header", "inspect"]);
  assert.ok(!("decode" in wasm.Header.prototype));
  assert.ok(!("metadata" in wasm.Header.prototype));
  assert.ok(!("dimensions" in wasm.Header.prototype));
});

test("inspection reads only the required prefix and passthrough returns the host buffer", () => {
  let bytesRead = 0;
  withHeader("tests/fixtures/screen.png", (prefix, len) => {
    bytesRead = prefix.length;
    assert.ok(bytesRead < len);
    return inspect(prefix, len);
  }, header => {
    assert.equal(header.needed, 0);
    assert.throws(() => header.validate({
      ...requestFor(1280, 720), region: { x: 3840, y: 0, width: 1, height: 1 },
    }), { name: "InvalidRegion", message: /3840 × 2160/ });
  });
  assert.ok(bytesRead > 0);

  const bytes = fixture("exif-1.png");
  const partial = inspect(bytes.subarray(0, 33), bytes.length);
  assert.equal(partial.needed, bytes.length);
  partial.free();

  const header = inspect(bytes, bytes.length);
  const image = header.prepare(bytes, requestFor(5, 3, bytes.length));
  header.free();
  assert.equal(Object.getPrototypeOf(image), Object.prototype);
  assert.deepEqual(Object.keys(image).sort(), ["bytes", "view"]);
  assert.equal(image.bytes, bytes);
  assert.equal(image.view.format, "png");
});

test("header validation defers JPEG trailer sizing and passthrough borrows only the image", () => {
  // A 295 MP JPEG can pass through but cannot be rendered at full size.
  const jpeg = fixture("baseline.jpg");
  const sof = jpeg.indexOf(Buffer.of(0xff, 0xc0));
  jpeg.writeUInt16BE(22870, sof + 5);
  jpeg.writeUInt16BE(12901, sof + 7);
  const file = Buffer.concat([jpeg, Buffer.alloc(8192)]);
  const header = inspect(jpeg, file.length);
  header.validate(requestFor(2000, 2000));
  // @ts-expect-error Verify Rust rejects malformed requests from untyped callers.
  assert.throws(() => header.validate({ limits: {} }), { name: "Constraints" });
  assert.throws(() => header.validate(requestFor(10000, 10000)), { name: "Resource" });

  const request = requestFor(12901, 22870, jpeg.length);
  header.validate(request);
  const image = header.prepare(file, request);
  header.free();
  assert.deepEqual([image.view.sourceWidth, image.view.sourceHeight], [12901, 22870]);
  assert.equal(image.bytes.buffer, file.buffer);
  assert.equal(image.bytes.byteOffset, file.byteOffset);
  assert.deepEqual(Buffer.from(image.bytes), jpeg);
});

test("prepare validates the JPEG ending after inspection", () => {
  const bytes = fixture("baseline.jpg").subarray(0, -2);
  const header = inspect(bytes, bytes.length);
  assert.throws(() => header.prepare(bytes, requestFor(5, 3)), { name: "Corrupt" });
  header.free();
});

test("Wasm reports upright dimensions when encoding cannot fit", () => {
  const bytes = fixture("exif-6.png");
  const header = inspect(bytes, bytes.length);
  const request = requestFor(3, 5, 60);
  header.validate(request);
  assert.throws(() => header.prepare(bytes, request), {
    name: "Constraints", message: /^Original 3 × 5\..*byte budget\. Try a smaller region\.$/,
  });
  header.free();
});

test("rendering returns plain bytes and upright coordinates after freeing the header", () => {
  const image = bindings.prepare("tests/fixtures/exif-6.png", requestFor(2, 3));
  assert.equal(Object.getPrototypeOf(image), Object.prototype);
  assert.deepEqual(Object.keys(image).sort(), ["bytes", "view"]);
  const { bytes, view } = image;
  assert.ok(bytes instanceof Uint8Array);
  assert.deepEqual(view, {
    format: "png", width: 2, height: 3, sourceWidth: 3, sourceHeight: 5,
    sourceRect: { x: 0, y: 0, width: 3, height: 5 },
  });
  const { width, height } = PNG.sync.read(Buffer.from(bytes));
  assert.deepEqual([width, height], [2, 3]);
});

test("a byte-limited crop shrinks rather than losing transparency", () => {
  const input = new PNG({ width: 80, height: 80 });
  for (let i = 0; i < input.data.length; i += 4) {
    const x = (i / 4) % input.width;
    const y = Math.floor(i / 4 / input.width);
    input.data.set([x * y, x * (255 - y), x * x + y * y, 128], i);
  }
  const bytes = PNG.sync.write(input);
  const header = inspect(bytes, bytes.length);
  const region = { x: 7, y: 4, width: 64, height: 64 };
  const request = { ...requestFor(80, 80, 3000), region };
  const image = header.prepare(bytes, request);
  header.free();
  assert.ok(image.bytes.byteLength <= request.limits.maxBytes);
  const { format, width } = image.view;
  assert.equal(format, "png");
  assert.ok(width < region.width);
  const { data } = PNG.sync.read(Buffer.from(image.bytes));
  for (let i = 3; i < data.length; i += 4) assert.equal(data[i], 128);
});
