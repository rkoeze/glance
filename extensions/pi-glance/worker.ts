import { parentPort } from "node:worker_threads";
import { withSource, type Request, type View } from "./bindings.ts";

const port = parentPort!;
port.on("message", ({ path, request }: { path: string; request: Request }) => {
  try {
    const { bytes, view } = withSource(path, request, source => {
      const image = source.prepare(request);
      try {
        return { bytes: image.bytes, view: image.info() as View };
      } finally {
        image.free();
      }
    });
    port.postMessage({ bytes, view }, [bytes.buffer as ArrayBuffer]);
  } catch (e) {
    const error = e as Error;
    port.postMessage({ error: { code: error.name, message: error.message } });
  }
});
