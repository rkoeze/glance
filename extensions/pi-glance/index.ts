import { resolve } from "node:path";
import { defineTool, type ExtensionAPI, type ExtensionToolContext } from "@earendil-works/pi-coding-agent";
import { imageLimits } from "@earendil-works/pi-durable/tools";
import { Type } from "typebox";
import type { Region, Request, View } from "./bindings.ts";
import { prepareImage } from "./processor.ts";

function resolveRequest(model: ExtensionToolContext["model"], region?: Region, allowLossy = false): Request {
  if (model?.input && !model.input.includes("image")) throw new Error("Active model does not accept images");
  const { maxWidth, maxHeight, maxBytes: base64Limit } = imageLimits(model);
  // Pi re-encodes at equality. Each group of 4 Base64 characters holds up to 3 bytes.
  const maxBytes = 3 * Math.max(0, Math.ceil(base64Limit / 4) - 1);
  return { region, limits: { maxWidth, maxHeight, maxBytes }, allowLossy };
}

const parameters = Type.Object({
  path: Type.String({ minLength: 1, description: "Relative or absolute path to the image" }),
  region: Type.Optional(Type.Object({
    x: Type.Integer({ minimum: 0 }), y: Type.Integer({ minimum: 0 }),
    width: Type.Integer({ minimum: 1 }), height: Type.Integer({ minimum: 1 }),
  }, { additionalProperties: false })),
  allowLossy: Type.Optional(Type.Boolean({
    description: "Allow lossy compression or further downscaling to fit the byte limit. Defaults to false.",
  })),
}, { additionalProperties: false });

const readImage = defineTool<typeof parameters, View | { code: string }>({
  name: "read_image",
  label: "Read image",
  promptSnippet: "Read a whole image or a crop.",
  description: "Pass a path to read an entire PNG, JPEG or WebP image. " +
    "To crop, specify a region in pixels from the original image's top-left corner.",
  parameters,

  async execute(_id, { path, region, allowLossy }, signal, _onUpdate, ctx) {
    signal?.throwIfAborted();
    try {
      const file = resolve(ctx.cwd, path.replace(/^@/, ""));
      const request = resolveRequest(ctx.model, region, allowLossy);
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
