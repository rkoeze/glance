import { withHeader } from "./internal.ts";
import { inspect, type PreparedImage, type Request } from "./pkg/glance.js";

export type { PreparedImage, Region, Request, View } from "./pkg/glance.js";

export function prepare(path: string, request: Request): PreparedImage {
  return withHeader(path, inspect, (header, read) => {
    header.validate(request);
    return header.prepare(read(), request);
  });
}
