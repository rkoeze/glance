import { readFile } from "node:fs/promises";
import { resolve } from "node:path";
import { defineTool, detectSupportedImageMimeTypeFromFile, type ExtensionAPI } from "@earendil-works/pi-coding-agent";
import { Type } from "typebox";
import { prepareImage } from "./processor.ts";

export const readImage = defineTool({
  name: "read_image",
  label: "Read image",
  promptSnippet: "Read an image from the filesystem at the detail needed for the question.",
  description: `Read an image from the filesystem. Choose an intent based on the user's question.

- Use \`overview\` for a general description, identifying subjects, dominant colors or composition.
- Use \`fine_detail\` to read text, examine small features, compare subtle differences or understand intricate structures.`,
  parameters: Type.Object({
    path: Type.String({ minLength: 1, description: "Relative or absolute path to the image" }),
    intent: Type.Enum(["overview", "fine_detail"], { type: "string" }),
  }, { additionalProperties: false }),

  async execute(_id, { path, intent }, signal, _onUpdate, ctx) {
    signal?.throwIfAborted();
    const file = resolve(ctx.cwd, path.replace(/^@/, ""));
    const mimeType = await detectSupportedImageMimeTypeFromFile(file);
    if (!mimeType) throw new Error(`Unsupported image: ${path}`);

    const bytes = await readFile(file, { signal });
    const image = await prepareImage(bytes, mimeType, intent);
    signal?.throwIfAborted();
    if (!image) throw new Error(`Could not decode or fit image: ${path}`);

    return {
      content: [{ type: "image", data: image.data, mimeType: image.mimeType }],
      details: { intent, resized: image.resized, convertedFrom: image.convertedFrom },
    };
  },
});

export default function glance(pi: ExtensionAPI) {
  pi.registerTool(readImage);
}
