import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { closeSync, constants, openSync } from "node:fs";
import { mkdtemp, readFile, rm, symlink, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { test, type TestContext } from "node:test";
import type { ExtensionAPI, ExtensionToolContext, ToolDefinition } from "@earendil-works/pi-coding-agent";
import { DEFAULT_IMAGE_LIMITS } from "@earendil-works/pi-durable/tools";
import { PNG } from "pngjs";
import type { TObject } from "typebox";
import { Value } from "typebox/value";
import glance from "../extensions/pi-glance/index.ts";
import type { Region, View } from "../extensions/pi-glance/bindings.ts";

const agent = import.meta.resolve("@earendil-works/pi-coding-agent");
const { normalizeToolResultImages } = await import(new URL("utils/tool-result-images.js", agent).href);

const tools: unknown[] = [];
glance({ registerTool: tool => { tools.push(tool); } } as ExtensionAPI);
const readImage = tools[0] as ToolDefinition<TObject, View | { code: string }>;

async function workspace(t: TestContext) {
  const cwd = await mkdtemp(join(tmpdir(), "pi-glance-"));
  t.after(() => rm(cwd, { recursive: true, force: true }));
  const resize: { maxBytes?: number; maxWidth?: number; maxHeight?: number } = {};
  const model = { provider: "custom", input: ["image"], inputLimits: { images: { resize } } };
  const ctx = { cwd, model } as ExtensionToolContext;
  return {
    file: join(cwd, "image.jpg"), resize, ctx,
    read: (path: string, region?: Region, signal?: AbortSignal) =>
      readImage.execute("call", { path, region }, signal, undefined, ctx),
  };
}

test("read_image exposes only a path and an optional integer region", () => {
  assert.equal(tools.length, 1);
  assert.equal(readImage.name, "read_image");
  assert.deepEqual(Object.keys(readImage.parameters.properties).sort(), ["path", "region"]);
  const valid = (args: unknown) => Value.Check(readImage.parameters, args);
  const path = "photo.jpg";
  const region = { x: 0, y: 1, width: 1, height: 1 };
  assert.ok(valid({ path }));
  assert.ok(valid({ path, region }));
  for (const invalid of [{}, { path: "" }, { path, intent: "overview" }, { path, jpegQuality: 80 },
    { path, allowedFormats: ["png"] },
    { path, region: { ...region, width: 0 } }, { path, region: { ...region, y: -1 } },
    { path, region: { ...region, x: 0.5 } }]) assert.ok(!valid(invalid));
});

test("detects content and resolves the current model and file again on every call", async t => {
  const { file, read, resize } = await workspace(t);
  const small = await readFile("tests/fixtures/exif-1.png");
  await writeFile(file, small);
  resize.maxBytes = small.toString("base64").length + 1;
  const first = await read("@image.jpg");
  assert.deepEqual(first.content[0], { type: "image", data: small.toString("base64"), mimeType: "image/png" });
  assert.ok(!("operation" in first.details));
  assert.ok(!("binaryLen" in first.details));
  resize.maxBytes = 7;
  const impossible = await read(file);
  assert.equal(impossible.isError, true);
  assert.ok("code" in impossible.details);
  assert.equal(impossible.details.code, "Constraints");
  assert.deepEqual(impossible.content.map((b: { type: string }) => b.type), ["text"]);
  resize.maxBytes = 81; // 60 binary bytes: passes the header check but not even 1 × 1 fits.
  const exhausted = await read(file);
  assert.deepEqual(exhausted.details, { code: "Constraints" });
  assert.equal(exhausted.content[0].type, "text");
  assert.match(exhausted.content[0].text, /Original 5 × 3.*byte budget.*Try a smaller region/);
  delete resize.maxBytes;
  resize.maxWidth = 3;
  await writeFile(file, await readFile("tests/fixtures/grid.webp"));
  const result = await read(file);
  assert.ok("width" in result.details);
  assert.equal(result.details.width, 3);
  assert.equal(result.details.height, 2);
  assert.equal(result.details.format, "png");
});

test("a path-only read can fall back to JPEG and a crop recovers original pixels", async t => {
  const { file, read, resize } = await workspace(t);
  const image = new PNG({ width: 64, height: 64 });
  image.data.fill(255);
  for (let y = 0; y < image.height; y++) {
    for (let x = 0; x < image.width; x++) image.data[4 * (y * image.width + x)] = x * y;
  }
  await writeFile(file, PNG.sync.write(image));
  resize.maxWidth = 63;
  resize.maxBytes = 4000; // Enough for JPEG but not a lossless resize.
  const overview = await read(file);
  assert.ok("format" in overview.details);
  assert.equal(overview.details.format, "jpeg");
  assert.equal(overview.details.width, 63);
  assert.ok(!("jpegQuality" in overview.details));
  assert.equal(overview.content[0].type, "image");
  assert.ok(overview.content[0].data.length < resize.maxBytes);
  assert.strictEqual(await normalizeToolResultImages(overview.content, { resizeOptions: resize }), overview.content);

  const crop = await read(file, { x: 20, y: 12, width: 8, height: 8 });
  assert.equal(crop.content[0].type, "image");
  assert.equal(crop.content[0].mimeType, "image/png");
  const expected = new PNG({ width: 8, height: 8 });
  PNG.bitblt(image, expected, 20, 12, 8, 8, 0, 0);
  const png = PNG.sync.read(Buffer.from(crop.content[0].data, "base64"));
  assert.equal(png.alpha, false);
  assert.deepEqual(png.data, expected.data);
});

test("Pi sends only the JPEG when a trailer puts the file over budget", async t => {
  const { file, read, resize } = await workspace(t);
  const jpeg = await readFile("tests/fixtures/baseline.jpg");
  await writeFile(file, Buffer.concat([jpeg, Buffer.alloc(8192)]));
  const data = jpeg.toString("base64");
  resize.maxBytes = data.length + 1;
  const { content } = await read(file);
  assert.deepEqual(content[0], { type: "image", mimeType: "image/jpeg", data });
});

test("Pi preserves an in-bounds WebP for a custom provider", async t => {
  const { read } = await workspace(t);
  const path = resolve("tests/fixtures/grid.webp");
  const { content } = await read(path);
  assert.deepEqual(content[0], { type: "image", mimeType: "image/webp", data: await readFile(path, "base64") });
  assert.strictEqual(await normalizeToolResultImages(content), content);
});

test("an exact Base64 limit keeps the PNG lossless and prevents a second resize by Pi", async t => {
  const { read, resize } = await workspace(t);
  const file = resolve("tests/fixtures/exif-1.png");
  const original = await readFile(file);
  resize.maxBytes = original.toString("base64").length;

  const result = await read(file);
  const [image] = result.content;
  assert.equal(image.type, "image");
  assert.equal(image.mimeType, "image/png");
  assert.ok(image.data.length < resize.maxBytes);
  const png = PNG.sync.read(Buffer.from(image.data, "base64"));
  assert.deepEqual(png.data, PNG.sync.read(original).data);
  assert.strictEqual(await normalizeToolResultImages(result.content, { resizeOptions: resize }), result.content);
});

test("Pi default image handling preserves the overview and zoom byte-for-byte", async t => {
  const { read, resize } = await workspace(t);
  const file = resolve("tests/fixtures/screen.png");
  const defaults = await read(file);
  assert.ok("width" in defaults.details);
  assert.equal(defaults.details.width, DEFAULT_IMAGE_LIMITS.maxWidth);

  resize.maxWidth = 1280;
  resize.maxHeight = 720;
  const readPng = async (region?: Region) => {
    const result = await read(file, region);
    const [image, note] = result.content;
    assert.equal(image.type, "image");
    assert.equal(note.type, "text");
    assert.ok("width" in result.details);
    assert.match(note.text, /Original 3840 × 2160.*Crop coordinates use original pixels/);
    const bytes = Buffer.from(image.data, "base64");
    const processed = await normalizeToolResultImages(result.content, { resizeOptions: resize });
    assert.strictEqual(processed, result.content);
    assert.equal(processed[0].type, "image");
    assert.equal(processed[0].data, image.data);
    assert.equal(processed[0].mimeType, "image/png");
    return { bytes, note: note.text, info: result.details };
  };
  const overview = await readPng();
  assert.match(overview.note, /Returned 1280 × 720/);
  const { width, height } = PNG.sync.read(overview.bytes);
  const xScale = overview.info.sourceWidth / width;
  const yScale = overview.info.sourceHeight / height;
  const region = { x: 400 * xScale, y: 100 * yScale, width: 240 * xScale, height: 160 * yScale };
  assert.deepEqual(region, { x: 1200, y: 300, width: 720, height: 480 });
  const crop = await readPng(region);
  assert.match(crop.note, /Crop \(1200, 300\), 720 × 480. Returned 720 × 480/);
  assert.deepEqual(crop.info.sourceRect, region);
  const original = PNG.sync.read(await readFile(file));
  const expected = new PNG({ width: 720, height: 480 });
  PNG.bitblt(original, expected, 1200, 300, 720, 480, 0, 0);
  assert.deepEqual(PNG.sync.read(crop.bytes).data, expected.data);
});

test("a FIFO without a writer cannot block the next image", { skip: process.platform === "win32" }, async t => {
  const { file, read, ctx } = await workspace(t);
  execFileSync("mkfifo", [file]);
  const link = join(ctx.cwd, "link.png");
  await symlink(resolve("tests/fixtures/exif-1.png"), link);

  // Release a blocking open if it regresses, so the test fails instead of hanging.
  let neededWriter = false;
  const watchdog = setTimeout(() => {
    neededWriter = true;
    closeSync(openSync(file, constants.O_RDWR | constants.O_NONBLOCK));
  }, 3000);
  t.after(() => clearTimeout(watchdog));
  const [fifo, image] = await Promise.all([read(file), read(link)]);
  assert.equal(neededWriter, false);
  assert.equal(fifo.isError, true);
  assert.equal(fifo.content[0].type, "text");
  assert.match(fifo.content[0].text, /regular image file/);
  assert.equal(image.content[0].type, "image");
});

test("cancelling a queued read settles before the active read without releasing its worker", async t => {
  const { read, file } = await workspace(t);
  const controller = new AbortController();
  const order: string[] = [];
  const first = read(resolve("tests/fixtures/screen.png")).then(result => {
    order.push("first");
    return result;
  });
  const cancelled = read(file, undefined, controller.signal);
  const last = read(resolve("tests/fixtures/exif-1.png")).then(result => {
    order.push("last");
    return result;
  });
  controller.abort();
  await assert.rejects(cancelled, { name: "AbortError" });
  assert.deepEqual(order, []);

  const [a, b] = await Promise.all([first, last]);
  assert.deepEqual(order, ["first", "last"]);
  assert.ok("sourceWidth" in a.details && "sourceWidth" in b.details);
  assert.deepEqual([a.details.sourceWidth, b.details.sourceWidth], [3840, 5]);
});

test("failures return text only, with original upright bounds for a bad region", async t => {
  const { file, read } = await workspace(t);
  for (const data of [null, "not an image", (await readFile("tests/fixtures/exif-1.png")).subarray(0, 33)]) {
    if (data) await writeFile(file, data);
    const result = await read(file);
    assert.equal(result.isError, true);
    assert.equal(result.content.length, 1);
    assert.equal(result.content[0].type, "text");
  }
  await writeFile(file, await readFile("tests/fixtures/exif-6.png"));
  for (const x of [3, -1, 0.5]) {
    const failure = await read(file, { x, y: 0, width: 1, height: 1 });
    assert.equal(failure.isError, true);
    assert.equal(failure.content[0].type, "text");
    assert.match(failure.content[0].text, /3 × 5/);
  }
  await assert.rejects(read(file, undefined, AbortSignal.abort()), { name: "AbortError" });
});
