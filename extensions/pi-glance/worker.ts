import { parentPort } from "node:worker_threads";
import { prepare, type Request } from "./bindings.ts";

const port = parentPort!;
port.on("message", ({ path, request }: { path: string; request: Request }) => {
  try {
    const image = prepare(path, request);
    port.postMessage(image, [image.bytes.buffer as ArrayBuffer]);
  } catch (e) {
    const error = e as Error;
    port.postMessage({ error: { code: error.name, message: error.message } });
  }
});
