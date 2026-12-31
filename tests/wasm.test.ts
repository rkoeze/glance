import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { PNG } from "pngjs";
import { fromBytes, inspectFile, type Request } from "../extensions/pi-glance/bindings.ts";
import { inspect } from "../extensions/pi-glance/pkg/glance.js";

const fixture = (name: string) => readFileSync(`tests/fixtures/${name}`);
const requestFor = (maxWidth: number, maxHeight: number, maxBytes = 3_538_944): Request => ({
  limits: { maxWidth, maxHeight, maxBytes },
});

test("inspection reads only the required prefix and passthrough returns the host buffer", () => {
  const { bytesRead, metadata } = inspectFile("tests/fixtures/screen.png");
  assert.ok(bytesRead < metadata.encodedLen);

  const bytes = fixture("exif-1.png");
  const partial = inspect(bytes.subarray(0, 33), bytes.length);
  assert.equal(partial.needed, bytes.length);
  partial.free();

  const source = fromBytes(bytes);
  const image = source.prepare(requestFor(5, 3, bytes.length));
  assert.equal(image.bytes, bytes);
  image.free();
  source.free();
});

test("header validation defers JPEG trailer sizing and passthrough borrows only the image", () => {
  // A 295 MP JPEG can pass through but cannot be rendered at full size.
  const jpeg = fixture("baseline.jpg");
  const sof = jpeg.indexOf(Buffer.of(0xff, 0xc0));
  jpeg.writeUInt16BE(22870, sof + 5);
  jpeg.writeUInt16BE(12901, sof + 7);
  const file = Buffer.concat([jpeg, Buffer.alloc(8192)]);
  const header = inspect(jpeg, file.length);
  assert.equal(header.metadata().encodedLen, file.length);
  header.validate(requestFor(2000, 2000));
  assert.throws(() => header.validate({ limits: {} }), { name: "Constraints" });
  assert.throws(() => header.validate(requestFor(10000, 10000)), { name: "Resource" });

  const request = requestFor(12901, 22870, jpeg.length);
  header.validate(request);
  const image = header.prepare(file, request);
  assert.equal(image.bytes.buffer, file.buffer);
  assert.equal(image.bytes.byteOffset, file.byteOffset);
  assert.deepEqual(Buffer.from(image.bytes), jpeg);
  image.free();
  header.free();
});

test("prepare and decode both validate the JPEG ending after inspection", () => {
  const source = fromBytes(fixture("baseline.jpg").subarray(0, -2));
  assert.throws(() => source.prepare(requestFor(5, 3)), { name: "Corrupt" });
  assert.throws(() => source.decode(), { name: "Corrupt" });
  source.free();
});

test("decoded pixels and upright metadata survive freeing the source", () => {
  const source = fromBytes(fixture("exif-6.png"));
  const meta = source.metadata();
  const decoded = source.decode();
  source.free();

  assert.deepEqual([meta.width, meta.height, meta.orientation], [3, 5, 6]);
  const request = requestFor(2, 3);
  const image = decoded.prepare(request);
  decoded.free();
  assert.deepEqual(image.info(), {
    format: "png", width: 2, height: 3, sourceWidth: 3, sourceHeight: 5,
    sourceRect: { x: 0, y: 0, width: 3, height: 5 },
  });
  assert.deepEqual(image.toOriginalRegion({ x: 1, y: 1, width: 1, height: 1 }),
    { x: 1, y: 1, width: 2, height: 3 });
  assert.ok(image.compatible("a", "a", request));
  assert.ok(!image.compatible("a", "b", request));
  image.free();
});

test("a byte-limited crop shrinks rather than losing transparency", () => {
  const input = new PNG({ width: 80, height: 80 });
  for (let i = 0; i < input.data.length; i += 4) {
    const x = (i / 4) % input.width;
    const y = Math.floor(i / 4 / input.width);
    input.data.set([x * y, x * (255 - y), x * x + y * y, 128], i);
  }
  const source = fromBytes(PNG.sync.write(input));
  const region = { x: 7, y: 4, width: 64, height: 64 };
  const request = { ...requestFor(80, 80, 3000), region };
  const image = source.prepare(request);
  assert.ok(image.bytes.byteLength <= request.limits.maxBytes);
  const { format, width } = image.info();
  assert.equal(format, "png");
  assert.ok(width < region.width);
  const { data } = PNG.sync.read(Buffer.from(image.bytes));
  for (let i = 3; i < data.length; i += 4) assert.equal(data[i], 128);
  image.free();
  source.free();
});
