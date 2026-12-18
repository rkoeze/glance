import assert from "node:assert/strict";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test, type TestContext } from "node:test";
import type { ExtensionAPI, ExtensionToolContext } from "@earendil-works/pi-coding-agent";
import { createNodePhotonImages } from "@earendil-works/pi-durable/images/node";
import { createNodePiImages } from "@earendil-works/pi-durable/images/pi-images/node";
import { DEFAULT_IMAGE_LIMITS } from "@earendil-works/pi-durable/tools";
import { Value } from "typebox/value";
import glance, { readImage } from "../extensions/pi-glance/index.ts";

// Alternating black and white columns, 2×2 and 4000×4.
const small = Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAAAAABX3VL4AAAADklEQVR4nGP4z8DwnwEABv8B/wcrjvYAAAAASUVORK5CYII=", "base64");
const wide = Buffer.from("iVBORw0KGgoAAAANSUhEUgAAD6AAAAAECAAAAAC/0Z/PAAAAMklEQVR4nO3XMQ0AAAzDsPIn3cHoDssE8iYNAAAAsDYPAAAAAAw6AAAAvDAPAAAAAJoDh34ikhZsfxcAAAAASUVORK5CYII=", "base64");

async function workspace(t: TestContext) {
  const cwd = await mkdtemp(join(tmpdir(), "pi-glance-"));
  t.after(() => rm(cwd, { recursive: true, force: true }));
  return {
    file: join(cwd, "image.jpg"),
    read: (path: string, intent: "overview" | "fine_detail", signal?: AbortSignal) =>
      readImage.execute("call", { path, intent }, signal, undefined, { cwd } as ExtensionToolContext),
  };
}

test("registers only read_image and requires an explicit, supported intent", () => {
  const tools: unknown[] = [];
  glance({ registerTool: tool => { tools.push(tool); } } as ExtensionAPI);
  assert.deepEqual(tools, [readImage]);
  assert.equal(readImage.name, "read_image");
  const valid = (args: unknown) => Value.Check(readImage.parameters, args);
  assert.ok(valid({ path: "photo.jpg", intent: "overview" }));
  assert.ok(valid({ path: "photo.jpg", intent: "fine_detail" }));
  assert.ok(!valid({ path: "photo.jpg" }));
  assert.ok(!valid({ path: "photo.jpg", intent: "auto" }));
  assert.ok(!valid({ intent: "overview" }));
});

test("detects content, preserves small images and re-reads a changed file", async t => {
  const { file, read } = await workspace(t);
  await writeFile(file, small);
  const first = await read("@image.jpg", "overview");
  assert.deepEqual(first.content, [{ type: "image", data: small.toString("base64"), mimeType: "image/png" }]);
  await writeFile(file, wide);
  const next = await read(file, "overview");
  assert.deepEqual(next.details, {
    intent: "overview", convertedFrom: undefined,
    resized: { from: { width: 4000, height: 4 }, to: { width: 2000, height: 2 } },
  });
});

test("each intent uses the specified Durable processor at the default limits", async t => {
  const { file, read } = await workspace(t);
  await writeFile(file, wide);
  const images = [];
  for (const [intent, create] of [["overview", createNodePiImages], ["fine_detail", createNodePhotonImages]] as const) {
    const expected = await (await create()).prepare(wide, "image/png", DEFAULT_IMAGE_LIMITS);
    assert.ok(expected?.resized);
    const result = await read("image.jpg", intent);
    assert.deepEqual(result.details, { intent, resized: expected.resized, convertedFrom: expected.convertedFrom });
    assert.deepEqual(result.content, [{ type: "image", data: expected.data, mimeType: expected.mimeType }]);
    images.push(expected.data);
  }
  assert.notEqual(images[0], images[1]);
});

test("missing, non-image, corrupt and cancelled reads fail rather than returning text or raw bytes", async t => {
  const { file, read } = await workspace(t);
  await assert.rejects(read(file, "overview"), /ENOENT/);
  await writeFile(file, "not an image");
  await assert.rejects(read(file, "overview"), /Unsupported image/);
  await writeFile(file, small.subarray(0, 33));
  await assert.rejects(read(file, "fine_detail"), /Could not decode/);
  await assert.rejects(read(file, "overview", AbortSignal.abort()), { name: "AbortError" });
});
