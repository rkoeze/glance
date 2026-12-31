import { closeSync, constants, fstatSync, openSync, readSync } from "node:fs";
import type { Header, Prepared, inspect } from "./pkg/glance.js";

export type Region = { x: number; y: number; width: number; height: number };
export type Format = "png" | "jpeg" | "webp";
export interface Request {
  region?: Region;
  limits: { maxWidth: number; maxHeight: number; maxBytes: number };
}
export interface View {
  format: Format;
  width: number;
  height: number;
  sourceWidth: number;
  sourceHeight: number;
  sourceRect: Region;
}

class Source {
  private readonly header: Header;
  private bytes: Uint8Array;

  constructor(header: Header, bytes: Uint8Array) {
    this.header = header;
    this.bytes = bytes;
  }

  metadata() { return this.header.metadata(); }
  prepare(request: Request): Prepared { return this.header.prepare(this.bytes, request); }
  decode() { return this.header.decode(this.bytes); }
  free() {
    this.bytes = new Uint8Array();
    this.header.free();
  }
}

export type { Source };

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

// Bind once so the benchmark can use its instrumented Wasm build.
export function createBindings(inspectPrefix: typeof inspect) {
  function fromBytes(bytes: Uint8Array) {
    if (bytes.length > 0xffff_ffff) throw new RangeError("Image exceeds file size limit");
    let size = Math.min(bytes.length, 4096);
    for (;;) {
      const header = inspectPrefix(bytes.subarray(0, size), bytes.length);
      if (!header.needed) return new Source(header, bytes);
      size = header.needed;
      header.free();
    }
  }

  function withHeader<T>(path: string, use: (header: Header, fd: number, prefix: Buffer, size: number) => T): T {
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
          if (!header.needed) return use(header, fd, prefix, size);
          prefix = readTo(fd, header.needed, prefix);
        } finally {
          header.free();
        }
      }
    } finally {
      closeSync(fd);
    }
  }

  function inspectFile(path: string) {
    return withHeader(path, (header, _fd, prefix) => ({
      metadata: header.metadata(), bytesRead: prefix.length,
    }));
  }

  function withSource<T>(path: string, request: Request | undefined, use: (source: Source) => T): T {
    return withHeader(path, (header, fd, prefix, size) => {
      if (request) header.validate(request);
      return use(new Source(header, readTo(fd, size, prefix)));
    });
  }

  return { fromBytes, inspectFile, withSource };
}
