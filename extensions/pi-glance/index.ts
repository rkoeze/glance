import { resolve } from "node:path";
import { defineTool, type ExtensionAPI, type ExtensionToolContext } from "@earendil-works/pi-coding-agent";
import { imageLimits } from "@earendil-works/pi-durable/tools";
import { Type } from "typebox";
import type { Format, Region, Request, View } from "./bindings.ts";
import { prepareImage } from "./processor.ts";

export function resolveRequest(model: ExtensionToolContext["model"], region?: Region): Request {
  if (model?.input && !model.input.includes("image")) throw new Error("Active model does not accept images");
  const { maxWidth, maxHeight, maxBytes: base64Limit } = imageLimits(model);
  // Pi re-encodes at equality. Each group of 4 Base64 characters holds up to 3 bytes.
  const maxBytes = 3 * Math.max(0, Math.ceil(base64Limit / 4) - 1);
  // OpenAI accepts all three still formats. For unknown providers stick to PNG/JPEG.
  const formats: Format[] = !model || ["openai", "openai-codex", "azure-openai-responses"].includes(model.provider)
    ? ["png", "jpeg", "webp"] : ["png", "jpeg"];
  return {
    region,
    limits: { maxWidth, maxHeight, maxBytes, allowedFormats: formats },
    // Only a quality explicitly configured by the harness permits a new lossy encoding.
    jpegQuality: model?.inputLimits?.images?.resize?.jpegQuality,
  };
}

const parameters = Type.Object({
  path: Type.String({ minLength: 1, description: "Relative or absolute path to the image" }),
  region: Type.Optional(Type.Object({
    x: Type.Integer({ minimum: 0 }), y: Type.Integer({ minimum: 0 }),
    width: Type.Integer({ minimum: 1 }), height: Type.Integer({ minimum: 1 }),
  }, { additionalProperties: false })),
}, { additionalProperties: false });

export const readImage = defineTool<typeof parameters, View | { code: string }>({
  name: "read_image",
  label: "Read image",
  promptSnippet: "Read an image or zoom into a rectangular region of the original.",
  description: "Read a still PNG, JPEG or WebP. Omit region for an overview. For detail, use a rectangle " +
    "in upright original pixels from the top left, including left/top and excluding right/bottom. " +
    "Scale displayed coordinates back to the original before requesting a crop.",
  parameters,

  async execute(_id, { path, region }, signal, _onUpdate, ctx) {
    signal?.throwIfAborted();
    try {
      const file = resolve(ctx.cwd, path.replace(/^@/, ""));
      const request = resolveRequest(ctx.model, region);
      const { bytes, view } = await prepareImage(file, request, signal);
      signal?.throwIfAborted();
      const rect = view.sourceRect;
      const crop = region ? ` Crop (${rect.x}, ${rect.y}), ${rect.width} × ${rect.height}.` : "";
      const text = `Original ${view.sourceWidth} × ${view.sourceHeight}.${crop} Returned ${view.width} × ${view.height}. Crop coordinates use original pixels.`;
      const data = Buffer.from(bytes.buffer, bytes.byteOffset, bytes.byteLength).toString("base64");
      return {
        content: [{ type: "image", data, mimeType: `image/${view.format}` }, { type: "text", text }],
        details: view,
      };
    } catch (e) {
      signal?.throwIfAborted();
      const error = e as Error;
      return { isError: true, content: [{ type: "text", text: error.message }], details: { code: error.name } };
    }
  },
});

export default function glance(pi: ExtensionAPI) {
  pi.registerTool(readImage);
}
