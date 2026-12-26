import { closeSync, constants, fstatSync, openSync, readSync } from "node:fs";
import { inspect, type Header, type Prepared } from "./pkg/glance.js";

export type Region = { x: number; y: number; width: number; height: number };
export type Format = "png" | "jpeg" | "webp";
export interface Request {
  region?: Region;
  limits: { maxWidth: number; maxHeight: number; maxBytes: number; allowedFormats: Format[] };
  jpegQuality?: number;
}
export interface View {
  operation: "passthrough" | "reencode" | "transform";
  format: Format;
  width: number;
  height: number;
  binaryLen: number;
  base64Len: number;
  sourceWidth: number;
  sourceHeight: number;
  sourceRect: Region;
  jpegQuality: number | null;
}

export class Source {
  private readonly header: Header;
  private bytes: Uint8Array;

  constructor(header: Header, bytes: Uint8Array) {
    this.header = header;
    this.bytes = bytes;
  }

  get byteLength() { return this.bytes.byteLength; }
  metadata() { return this.header.metadata(); }
  plan(request: Request) { return this.header.plan(request); }
  prepare(request: Request): Prepared { return this.header.prepare(this.bytes, request); }
  decode() { return this.header.decode(this.bytes); }
  free() {
    this.bytes = new Uint8Array();
    this.header.free();
  }
}

export function fromBytes(bytes: Uint8Array) {
  if (bytes.length > 0xffff_ffff) throw new RangeError("Image exceeds file size limit");
  let size = Math.min(bytes.length, 4096);
  for (;;) {
    const header = inspect(bytes.subarray(0, size), bytes.length);
    if (!header.needed) return new Source(header, bytes);
    size = header.needed;
    header.free();
  }
}

function readUntil(fd: number, bytes: Buffer, offset: number) {
  while (offset < bytes.length) {
    const n = readSync(fd, bytes, offset, bytes.length - offset, null);
    if (!n) throw new Error("Image changed while reading");
    offset += n;
  }
}

// Keep a single descriptor and never read the same bytes from disk twice.
// Metadata-only callers close it without reading the rest of the file.
function withHeader<T>(path: string, use: (header: Header, fd: number, prefix: Buffer, size: number) => T,
                       inspectPrefix = inspect): T {
  // A blocking open on a FIFO would never reach the descriptor check without a writer.
  const fd = openSync(path, constants.O_RDONLY | (constants.O_NONBLOCK ?? 0));
  try {
    const stat = fstatSync(fd);
    if (!stat.isFile()) throw new Error("Expected a regular image file");
    const { size } = stat;
    if (size > 0xffff_ffff) throw new RangeError("Image exceeds file size limit");
    let prefix = Buffer.allocUnsafeSlow(Math.min(4096, size));
    readUntil(fd, prefix, 0);
    for (;;) {
      const header = inspectPrefix(prefix, size);
      try {
        if (!header.needed) return use(header, fd, prefix, size);
        const next = Buffer.allocUnsafeSlow(header.needed);
        prefix.copy(next);
        readUntil(fd, next, prefix.length);
        prefix = next;
      } finally {
        header.free();
      }
    }
  } finally {
    closeSync(fd);
  }
}

export function inspectFile(path: string, inspectPrefix = inspect) {
  return withHeader(path, (header, _fd, prefix) => ({
    metadata: header.metadata(), bytesRead: prefix.length,
  }), inspectPrefix);
}

export function withSource<T>(path: string, request: Request | undefined, use: (source: Source) => T,
                              inspectPrefix = inspect): T {
  return withHeader(path, (header, fd, prefix, size) => {
    if (request) header.plan(request);
    let bytes = prefix;
    if (size > prefix.length) {
      bytes = Buffer.allocUnsafeSlow(size);
      prefix.copy(bytes);
      readUntil(fd, bytes, prefix.length);
    }
    return use(new Source(header, bytes));
  }, inspectPrefix);
}
