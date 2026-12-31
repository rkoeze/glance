import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { PNG } from "pngjs";
import { fromBytes, inspectFile, type Request } from "../extensions/pi-glance/bindings.ts";
import { inspect } from "../extensions/pi-glance/pkg/glance.js";

const fixture = (name: string) => readFileSync(`tests/fixtures/${name}`);
const requestFor = (w = 1280, h = 720): Request => ({
  limits: { maxWidth: w, maxHeight: h, maxBytes: 3_538_944 },
});

test("bounded prefix, exact limits, no host copy, overages and impossible constraints", () => {
  const bytes = fixture("exif-1.png");
  const partial = inspect(bytes.subarray(0, 33), bytes.length);
  assert.equal(partial.needed, bytes.length);
  partial.free();
  const source = fromBytes(bytes);
  const metadata = source.metadata();
  assert.equal(metadata.encodedLen, bytes.length);
  assert.ok(!("byteLength" in source));
  assert.ok(!("scanline" in metadata));
  const request = requestFor(5, 3);
  request.limits.maxBytes = bytes.length;
  const image = source.prepare(request);
  assert.equal(image.bytes, bytes);
  const view = image.info();
  assert.ok(!("binaryLen" in view));
  assert.ok(!("jpegQuality" in view));
  assert.ok(!("operation" in view));
  image.free();
  request.limits.maxBytes--;
  const smaller = source.prepare(request);
  assert.ok(smaller.bytes.byteLength <= request.limits.maxBytes);
  assert.equal(smaller.info().format, "png");
  smaller.free();
  request.limits.maxBytes = 1;
  assert.throws(() => source.prepare(request), { name: "Constraints" });
  source.free();
  assert.throws(() => inspect(bytes, 129 * 1024 * 1024), { name: "Resource" });
  for (const file of ["animated.webp", "animated.png"]) {
    assert.throws(() => fromBytes(fixture(file)), { name: "Unsupported" });
  }
  const retained = inspectFile("tests/fixtures/screen.png");
  assert.ok(retained.bytesRead < retained.metadata.encodedLen);
});

test("JPEG passthrough borrows only the primary image, not the file trailer", () => {
  const bytes = fixture("baseline.jpg");
  const request = requestFor();
  const source = fromBytes(bytes);
  const image = source.prepare(request);
  assert.equal(image.bytes, bytes);
  assert.ok(image.compatible("a", "a", request));
  image.free();
  source.free();

  request.limits.maxBytes = bytes.length;
  for (const trailer of [Buffer.alloc(8192), Buffer.from("Image_UTC_Data\0SEFT")]) {
    const file = Buffer.concat([bytes, trailer]);
    const source = fromBytes(file);
    assert.equal(source.metadata().encodedLen, file.length);
    const trimmed = source.prepare(request);
    assert.equal(trimmed.bytes.buffer, file.buffer);
    assert.equal(trimmed.bytes.byteOffset, file.byteOffset);
    assert.deepEqual(Buffer.from(trimmed.bytes), bytes);
    assert.ok(trimmed.compatible("a", "a", request));
    const tighter = { limits: { ...request.limits, maxBytes: bytes.length - 1 } };
    assert.ok(!trimmed.compatible("a", "a", tighter));
    const decoded = source.decode();
    const retained = decoded.prepare(requestFor(2, 2));
    const direct = source.prepare(requestFor(2, 2));
    assert.equal(direct.info().format, "jpeg");
    assert.deepEqual(retained.bytes, direct.bytes);
    direct.free();
    retained.free();
    decoded.free();
    trimmed.free();
    source.free();
  }
});

test("JPEG thumbnails cannot hide a missing primary end marker", () => {
  const bytes = fixture("baseline.jpg");
  const app = Buffer.of(0xff, 0xef, 0, 4, 0xff, 0xd9);
  for (const invalid of [
    bytes.subarray(0, -2),
    Buffer.concat([bytes.subarray(0, 2), app, bytes.subarray(2, -2)]),
  ]) {
    const bad = fromBytes(invalid);
    assert.throws(() => bad.prepare(requestFor()), { name: "Corrupt" });
    assert.throws(() => bad.decode(), { name: "Corrupt" });
    bad.free();
  }
});

test("the streaming JPEG limit does not lift the retained or buffered decode limits", () => {
  const baseline = fixture("baseline.jpg");
  const sof = baseline.indexOf(Buffer.from([0xff, 0xc0]));
  baseline.writeUInt16BE(22870, sof + 5);
  baseline.writeUInt16BE(12901, sof + 7);
  const source = fromBytes(baseline);
  const header = inspect(baseline, baseline.length);
  header.validate(requestFor(2000, 2000));
  assert.throws(() => header.validate({ limits: {} }), { name: "Constraints" });
  assert.throws(() => header.validate(requestFor(10000, 10000)), { name: "Resource" });
  header.free();
  assert.throws(() => source.decode(), { name: "Resource" });
  source.free();

  // A file larger than the byte budget might still fit without rendering a
  // 295 MP raster. Header-only validation must wait for the JPEG end marker.
  const padded = Buffer.concat([baseline, Buffer.of(0)]);
  const large = inspect(baseline, padded.length);
  const request = requestFor(12901, 22870);
  request.limits.maxBytes = baseline.length;
  large.validate(request);
  const original = large.prepare(padded, request);
  assert.deepEqual(Buffer.from(original.bytes), baseline);
  original.free();
  large.free();
  baseline.writeUInt16BE(20000, sof + 7);
  assert.throws(() => fromBytes(baseline), { name: "Resource" });
  const progressive = fixture("progressive.jpg");
  const frame = progressive.indexOf(Buffer.from([0xff, 0xc2]));
  progressive.writeUInt16BE(22870, frame + 5);
  progressive.writeUInt16BE(12901, frame + 7);
  assert.throws(() => fromBytes(progressive), { name: "Resource" });
});

test("shared still codecs, EXIF crops, release and retained metadata", () => {
  // Force lossless PNG even for the tiny JPEG fixtures to compare exact pixels.
  const request = requestFor();
  request.limits.maxBytes = 256;
  for (const { file, width, height, orientation, red } of JSON.parse(fixture("cases.json").toString())) {
    const source = fromBytes(fixture(file));
    const meta = source.metadata();
    assert.deepEqual([meta.width, meta.height, meta.orientation], [width, height, orientation]);
    const decoded = source.decode();
    const full = decoded.prepare(request);
    const original = PNG.sync.read(Buffer.from(full.bytes));
    if (red) assert.deepEqual([...original.data.filter((_, i) => i % 4 === 0)], red);
    full.free();
    source.free();
    for (const x of [0, 1, 2]) {
      const crop = decoded.prepare({ ...request, region: { x, y: 1, width: 1, height: 2 } });
      const expected = new PNG({ width: 1, height: 2 });
      PNG.bitblt(original, expected, x, 1, 1, 2, 0, 0);
      assert.deepEqual(PNG.sync.read(Buffer.from(crop.bytes)).data, expected.data);
      crop.free();
    }
    decoded.free();
    assert.equal(meta.storedWidth, 5);
  }
});

test("PNG inputs prefer PNG and preserve transparency", () => {
  const alpha = fromBytes(fixture("alpha.png"));
  const result = alpha.prepare(requestFor(2, 1));
  assert.deepEqual([...PNG.sync.read(Buffer.from(result.bytes)).data], [0, 0, 255, 85, 0, 170, 85, 255]);
  result.free();

  const crop = alpha.prepare({ ...requestFor(), region: { x: 1, y: 0, width: 2, height: 1 } });
  const rgb = PNG.sync.read(Buffer.from(crop.bytes));
  assert.equal(rgb.colorType, 2); // Opaque RGB, no alpha channel.
  assert.deepEqual([...rgb.data], [0, 0, 255, 255, 0, 255, 0, 255]);
  assert.equal(alpha.metadata().alpha, true);
  crop.free();
  const interlaced = fromBytes(fixture("interlaced.png"));
  assert.equal(interlaced.metadata().interlaced, true);
  const encoded = interlaced.prepare(requestFor(2, 1));
  assert.equal(encoded.info().format, "png");
  assert.ok(encoded.compatible("same", "same", requestFor(2, 1)));
  encoded.free();
  interlaced.free();
  alpha.free();
});

test("byte-limited crops automatically use JPEG or downscale to preserve alpha", () => {
  const input = new PNG({ width: 80, height: 80 });
  for (let i = 0; i < input.data.length; i += 4) {
    const x = (i / 4) % input.width;
    const y = Math.floor(i / 4 / input.width);
    input.data.set([x * y, x * (255 - y), x * x + y * y, 128], i);
  }
  const region = { x: 7, y: 4, width: 64, height: 64 };
  const request = { ...requestFor(), region };
  request.limits.maxBytes = 3000;
  for (const opaque of [false, true]) {
    if (opaque) for (let i = 3; i < input.data.length; i += 4) input.data[i] = 255;
    const source = fromBytes(PNG.sync.write(input));
    const image = source.prepare(request);
    const { format, width, height } = image.info();
    assert.ok(image.bytes.byteLength <= request.limits.maxBytes);
    assert.ok(image.compatible("a", "a", request));
    assert.ok(!image.compatible("a", "a", { ...requestFor(), region }));
    assert.deepEqual(image.toOriginalRegion({ x: 0, y: 0, width, height }), region);
    if (opaque) {
      assert.equal(format, "jpeg");
      assert.equal(width, region.width);
    } else {
      assert.equal(format, "png");
      assert.ok(width < region.width);
      const { data } = PNG.sync.read(Buffer.from(image.bytes));
      for (let i = 3; i < data.length; i += 4) assert.equal(data[i], 128);
    }
    image.free();
    source.free();
  }
});

test("zoom uses original pixels; reuse checks version, view, detail and limits", () => {
  const source = fromBytes(fixture("screen.png"));
  const overview = source.prepare(requestFor());
  const region = overview.toOriginalRegion({ x: 400, y: 100, width: 240, height: 160 });
  assert.deepEqual(region, { x: 1200, y: 300, width: 720, height: 480 });
  assert.ok(overview.compatible("a", "a", requestFor()));
  assert.ok(!overview.compatible("a", "b", requestFor()));
  assert.ok(!overview.compatible("a", "a", requestFor(2000, 2000)));
  assert.ok(!overview.compatible("a", "a", { ...requestFor(), region }));
  const budget = requestFor();
  budget.limits.maxBytes = overview.bytes.byteLength;
  assert.ok(overview.compatible("a", "a", budget));
  budget.limits.maxBytes--;
  assert.ok(!overview.compatible("a", "a", budget));
  const crop = source.prepare({ ...requestFor(301), region });
  assert.deepEqual(crop.toOriginalRegion({ x: 1, y: 1, width: 1, height: 1 }),
    { x: 1202, y: 302, width: 3, height: 3 });
  crop.free();
  overview.free();
  source.free();
});
