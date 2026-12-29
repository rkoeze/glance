import { createBindings } from "./internal.ts";
import { inspect } from "./pkg/glance.js";

export type { Format, Region, Request, Source, View } from "./internal.ts";
export const { fromBytes, inspectFile, withSource } = createBindings(inspect);
