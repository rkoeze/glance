import { Worker } from "node:worker_threads";
import type { Request, View } from "./bindings.ts";

type Result = { bytes: Uint8Array; view: View };
type Failure = { error: { code: string; message: string } };

let worker: Worker | undefined;
let idle: NodeJS.Timeout | undefined;
let queue = Promise.resolve();

// One job at a time bounds peak memory. Reuse the Wasm instance, not its images.
function run(path: string, request: Request, signal?: AbortSignal): Promise<Result> {
  clearTimeout(idle);
  const current = worker ??= new Worker(new URL("./worker.ts", import.meta.url), { execArgv: [] });
  current.ref();
  return new Promise((resolve, reject) => {
    function stop() {
      worker = undefined;
      void current.terminate();
    }
    function cleanup() {
      current.off("message", done);
      current.off("error", failed);
      current.off("exit", exited);
      signal?.removeEventListener("abort", aborted);
    }
    function done(result: Result | Failure) {
      cleanup();
      current.unref();
      idle = setTimeout(stop, 30_000).unref();
      if ("error" in result) {
        reject(Object.assign(new Error(result.error.message), { name: result.error.code }));
      } else resolve(result);
    }
    function failed(error: unknown) {
      cleanup();
      stop();
      reject(error);
    }
    function exited(code: number) { failed(new Error(`Image worker exited (${code})`)); }
    function aborted() { failed(signal?.reason); }
    current.once("message", done);
    current.once("error", failed);
    current.once("exit", exited);
    signal?.addEventListener("abort", aborted, { once: true });
    current.postMessage({ path, request });
  });
}

export function prepareImage(path: string, request: Request, signal?: AbortSignal) {
  // Cancelling a waiter settles its caller, not the queue slot behind the active job.
  return new Promise<Result>((resolve, reject) => {
    signal?.throwIfAborted();
    const cancelQueued = () => reject(signal?.reason);
    signal?.addEventListener("abort", cancelQueued, { once: true });
    queue = queue.then(async () => {
      signal?.removeEventListener("abort", cancelQueued);
      if (!signal?.aborted) resolve(await run(path, request, signal));
    }).catch(reject);
  });
}
