export type Region = { x: number; y: number; width: number; height: number };
type Format = "png" | "jpeg" | "webp";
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
export interface PreparedImage {
  bytes: Uint8Array;
  view: View;
}
