import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { PNG } from "pngjs";
import { fromBytes, inspectFile, type Request } from "../extensions/pi-glance/bindings.ts";
import { inspect } from "../extensions/pi-glance/pkg/glance.js";

const fixture = (name: string) => readFileSync(`test/fixtures/${name}`);
const png = (w = 1280, h = 720): Request => ({
  limits: { maxWidth: w, maxHeight: h, maxBytes: 3_538_944, allowedFormats: ["png"] },
});

test("bounded prefix, exact limits, no host copy, overages and impossible constraints", () => {
  const bytes = fixture("exif-1.png");
  const partial = inspect(bytes.subarray(0, 33), bytes.length);
  assert.equal(partial.needed, bytes.length);
  partial.free();
  const source = fromBytes(bytes);
  const request = png(5, 3);
  request.limits.maxBytes = bytes.length;
  const image = source.prepare(request);
  assert.equal(image.bytes, bytes);
  assert.equal(image.info().base64Len, bytes.toString("base64").length);
  assert.equal(image.info().operation, "passthrough");
  image.free();
  assert.equal(source.plan(png(4, 3)).operation, "transform");
  assert.equal(source.plan(png(5, 2)).operation, "transform");
  request.limits.maxBytes--;
  assert.equal(source.plan(request).operation, "reencode");
  request.limits.maxBytes = 1;
  assert.throws(() => source.prepare(request), { name: "Constraints" });
  source.free();
  assert.throws(() => inspect(bytes, 129 * 1024 * 1024), { name: "Resource" });
  for (const file of ["animated.webp", "animated.png"]) {
    assert.throws(() => fromBytes(fixture(file)), { name: "Unsupported" });
  }
  const retained = inspectFile("test/fixtures/screen.png");
  assert.ok(retained.bytesRead < retained.metadata.encodedLen);
});

test("JPEG passthrough requires FF D9 at the exact end of the file", () => {
  const bytes = fixture("baseline.jpg");
  const request = png();
  request.limits.allowedFormats = ["jpeg"];
  const source = fromBytes(bytes);
  const image = source.prepare(request);
  assert.equal(image.bytes, bytes);
  image.free();
  source.free();

  for (const invalid of [
    bytes.subarray(0, -2),
    Buffer.concat([bytes, Buffer.of(0)]),
    Buffer.concat([bytes, Buffer.from("trailing data")]),
  ]) {
    const bad = fromBytes(invalid);
    assert.throws(() => bad.prepare(request), { name: "Corrupt" });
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
  const { width, height } = source.plan(png(2000, 2000));
  assert.deepEqual([width, height], [1128, 2000]);
  assert.throws(() => source.decode(), { name: "Resource" });
  source.free();
  baseline.writeUInt16BE(20000, sof + 7);
  assert.throws(() => fromBytes(baseline), { name: "Resource" });
  const progressive = fixture("progressive.jpg");
  const frame = progressive.indexOf(Buffer.from([0xff, 0xc2]));
  progressive.writeUInt16BE(22870, frame + 5);
  progressive.writeUInt16BE(12901, frame + 7);
  assert.throws(() => fromBytes(progressive), { name: "Resource" });
});

test("shared still codecs, EXIF crops, release and retained metadata", () => {
  for (const { file, width, height, orientation, red } of JSON.parse(fixture("cases.json").toString())) {
    const source = fromBytes(fixture(file));
    const meta = source.metadata();
    assert.deepEqual([meta.width, meta.height, meta.orientation], [width, height, orientation]);
    const decoded = source.decode();
    const full = source.prepare(png());
    const original = PNG.sync.read(Buffer.from(full.bytes));
    if (red) assert.deepEqual([...original.data.filter((_, i) => i % 4 === 0)], red);
    full.free();
    source.free();
    for (const x of [0, 1, 2]) {
      const crop = decoded.prepare({ ...png(), region: { x, y: 1, width: 1, height: 2 } });
      const expected = new PNG({ width: 1, height: 2 });
      PNG.bitblt(original, expected, x, 1, 1, 2, 0, 0);
      assert.deepEqual(PNG.sync.read(Buffer.from(crop.bytes)).data, expected.data);
      crop.free();
    }
    decoded.free();
    assert.equal(meta.storedWidth, 5);
  }
});

test("transparency, interlacing and explicit JPEG policy survive the bindings", () => {
  const alpha = fromBytes(fixture("alpha.png"));
  const result = alpha.prepare(png(2, 1));
  assert.deepEqual([...PNG.sync.read(Buffer.from(result.bytes)).data], [0, 0, 255, 85, 0, 170, 85, 255]);
  result.free();
  const jpeg = png(2, 1);
  jpeg.limits.allowedFormats = ["jpeg"];
  const interlaced = fromBytes(fixture("interlaced.png"));
  assert.equal(interlaced.metadata().interlaced, true);
  assert.throws(() => interlaced.prepare(jpeg), { name: "Constraints" });
  jpeg.jpegQuality = 80;
  assert.throws(() => alpha.prepare(jpeg), { name: "Constraints" });
  const encoded = interlaced.prepare(jpeg);
  assert.equal(encoded.info().format, "jpeg");
  assert.equal(encoded.info().jpegQuality, 80);
  assert.ok(!encoded.compatible("same", "same", { ...jpeg, jpegQuality: undefined }));
  encoded.free();
  interlaced.free();
  alpha.free();
});

test("zoom uses original pixels; reuse checks version, view, detail and limits", () => {
  const source = fromBytes(fixture("screen.png"));
  const overview = source.prepare(png());
  const region = overview.toOriginalRegion({ x: 400, y: 100, width: 240, height: 160 });
  assert.deepEqual(region, { x: 1200, y: 300, width: 720, height: 480 });
  assert.ok(overview.compatible("a", "a", png()));
  assert.ok(!overview.compatible("a", "b", png()));
  assert.ok(!overview.compatible("a", "a", png(2000, 2000)));
  assert.ok(!overview.compatible("a", "a", { ...png(), region }));
  const low = png();
  low.limits.maxBytes = 10;
  assert.ok(!overview.compatible("a", "a", low));
  const crop = source.prepare({ ...png(301), region });
  assert.deepEqual(crop.toOriginalRegion({ x: 1, y: 1, width: 1, height: 1 }),
    { x: 1202, y: 302, width: 3, height: 3 });
  crop.free();
  overview.free();
  source.free();
});
