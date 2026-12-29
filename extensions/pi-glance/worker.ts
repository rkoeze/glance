import { parentPort } from "node:worker_threads";
import { withSource, type Request, type View } from "./bindings.ts";

const port = parentPort!;
port.on("message", ({ path, request }: { path: string; request: Request }) => {
  try {
    const { bytes, view } = withSource(path, request, source => {
      let image;
      try {
        image = source.prepare(request);
        return { bytes: image.bytes, view: image.info() as View };
      } catch (error) {
        if (error instanceof Error && error.name === "Constraints") {
          const { width, height } = source.metadata();
          const retry = request.allowLossy ? "Try a smaller region." : "Retry with allowLossy: true or a smaller region.";
          error.message = `Original ${width} × ${height}. ${error.message}. ${retry}`;
        }
        throw error;
      } finally {
        image?.free();
      }
    });
    port.postMessage({ bytes, view }, [bytes.buffer as ArrayBuffer]);
  } catch (e) {
    const error = e as Error;
    port.postMessage({ error: { code: error.name, message: error.message } });
  }
});
