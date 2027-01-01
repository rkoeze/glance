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
  for (const invalid of [{}, { path: "" }, { path, extra: true },
    { path, region: { ...region, width: 0 } }, { path, region: { ...region, y: -1 } },
    { path, region: { ...region, x: 0.5 } }]) assert.ok(!valid(invalid));
});

test("Pi reopens the path, detects the format by content and omits JPEG trailers", async t => {
  const { file, read, resize } = await workspace(t);
  for (const [name, format] of [["exif-1.png", "png"], ["baseline.jpg", "jpeg"], ["grid.webp", "webp"]]) {
    const bytes = await readFile(`tests/fixtures/${name}`);
    await writeFile(file, format === "jpeg" ? Buffer.concat([bytes, Buffer.alloc(8192)]) : bytes);
    const data = bytes.toString("base64");
    resize.maxBytes = data.length + 1;
    const { content } = await read("@image.jpg");
    assert.deepEqual(content[0], { type: "image", mimeType: `image/${format}`, data });
    assert.equal(content[1].type, "text");
    assert.doesNotMatch(content[1].text, /Downscaled|smaller region/);
    assert.strictEqual(await normalizeToolResultImages(content, { resizeOptions: resize }), content);
  }
});

test("impossible budgets return text only, with guidance if encoding was attempted", async t => {
  const { read, resize } = await workspace(t);
  const file = resolve("tests/fixtures/exif-1.png");
  for (const maxBytes of [7, 81]) {
    resize.maxBytes = maxBytes;
    const result = await read(file);
    assert.equal(result.isError, true);
    assert.deepEqual(result.details, { code: "Constraints" });
    assert.equal(result.content.length, 1);
    assert.equal(result.content[0].type, "text");
    // 81 Base64 characters allow 60 bytes: enough for headers but not even a 1 × 1 image.
    if (maxBytes === 81) assert.match(result.content[0].text, /Original 5 × 3.*byte budget.*Try a smaller region/);
    else assert.doesNotMatch(result.content[0].text, /Try a smaller region/);
  }
});

test("Pi accepts a JPEG fallback within the model's Base64 budget", async t => {
  const { file, read, resize } = await workspace(t);
  const image = new PNG({ width: 64, height: 64 });
  image.data.fill(255);
  for (let y = 0; y < image.height; y++) {
    for (let x = 0; x < image.width; x++) image.data[4 * (y * image.width + x)] = x * y;
  }
  await writeFile(file, PNG.sync.write(image));
  resize.maxWidth = 63;
  resize.maxBytes = 4000; // Enough for JPEG but not a lossless resize.
  const { content } = await read(file);
  assert.equal(content[0].type, "image");
  assert.equal(content[0].mimeType, "image/jpeg");
  assert.ok(content[0].data.length < resize.maxBytes);
  assert.strictEqual(await normalizeToolResultImages(content, { resizeOptions: resize }), content);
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

test("Pi suggests smaller regions only for downscaled images and crops", async t => {
  const { read, resize } = await workspace(t);
  const file = resolve("tests/fixtures/screen.png");
  const defaults = await read(file);
  assert.ok("width" in defaults.details);
  assert.equal(defaults.details.width, DEFAULT_IMAGE_LIMITS.maxWidth);

  resize.maxWidth = 1280;
  resize.maxHeight = 720;
  const hint = "For more detail, use read_image with a smaller region in original image coordinates.";
  const large = { x: 1200, y: 300, width: 1800, height: 1200 };
  const small = { x: 1200, y: 300, width: 720, height: 480 };
  for (const [crop, expected] of [
    [undefined, `Downscaled to 1280 × 720. ${hint}`],
    [large, `Crop (1200, 300), 1800 × 1200. Downscaled to 1080 × 720. ${hint}`],
    [small, "Crop (1200, 300), 720 × 480. Returned 720 × 480. Crop coordinates use original pixels."],
  ] as const) {
    const { content, details } = await read(file, crop);
    const [image, note] = content;
    assert.equal(image.type, "image");
    assert.equal(image.mimeType, "image/png");
    assert.equal(note.type, "text");
    assert.equal(note.text, `Original 3840 × 2160. ${expected}`);
    assert.ok("sourceRect" in details);
    if (crop) assert.deepEqual(details.sourceRect, crop);
    assert.strictEqual(await normalizeToolResultImages(content, { resizeOptions: resize }), content);
  }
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
