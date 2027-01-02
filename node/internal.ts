import { closeSync, constants, fstatSync, openSync, readSync } from "node:fs";
import type { Header, inspect } from "./pkg/glance.js";

function readTo(fd: number, size: number, prefix?: Buffer): Buffer {
  if (prefix?.length === size) return prefix;
  const bytes = Buffer.allocUnsafeSlow(size);
  let offset = prefix?.copy(bytes) ?? 0;
  while (offset < bytes.length) {
    const n = readSync(fd, bytes, offset, bytes.length - offset, null);
    if (!n) throw new Error("Image changed while reading");
    offset += n;
  }
  return bytes;
}

// Keep the descriptor and Wasm header alive only for the synchronous callback.
// Read beyond the prefix only after the caller has validated the request.
export function withHeader<T>(
  path: string,
  inspectPrefix: typeof inspect,
  use: (header: Header, read: () => Buffer) => T,
): T {
  // A blocking open on a FIFO would never reach the descriptor check without a writer.
  const fd = openSync(path, constants.O_RDONLY | (constants.O_NONBLOCK ?? 0));
  try {
    const stat = fstatSync(fd);
    if (!stat.isFile()) throw new Error("Expected a regular image file");
    const { size } = stat;
    if (size > 0xffff_ffff) throw new RangeError("Image exceeds file size limit");
    let prefix = readTo(fd, Math.min(4096, size));
    for (;;) {
      const header = inspectPrefix(prefix, size);
      try {
        if (!header.needed) return use(header, () => readTo(fd, size, prefix));
        prefix = readTo(fd, header.needed, prefix);
      } finally {
        header.free();
      }
    }
  } finally {
    closeSync(fd);
  }
}
