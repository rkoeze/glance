import { createNodePhotonImages } from "@earendil-works/pi-durable/images/node";
import { createNodePiImages } from "@earendil-works/pi-durable/images/pi-images/node";
import { DEFAULT_IMAGE_LIMITS } from "@earendil-works/pi-durable/tools";

// Durable starts each worker on first use and releases it when idle.
const overview = createNodePiImages();
const fineDetail = createNodePhotonImages();

export async function prepareImage(bytes: Uint8Array, mimeType: string, intent: "overview" | "fine_detail") {
  const processor = await (intent === "overview" ? overview : fineDetail);
  return processor.prepare(bytes, mimeType, DEFAULT_IMAGE_LIMITS);
}
