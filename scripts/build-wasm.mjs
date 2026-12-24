import { execFileSync } from "node:child_process";
import { existsSync } from "node:fs";

const target = "wasm32-unknown-unknown";
const metrics = process.argv.includes("--metrics");
const out = metrics ? "target/instrumented" : "extensions/pi-glance/pkg";
const bindgen = existsSync("target/bin/wasm-bindgen") ? "target/bin/wasm-bindgen" : "wasm-bindgen";
execFileSync("cargo", ["build", "--release", "--locked", "--target", target,
  ...(metrics ? ["--features", "metrics"] : [])], { stdio: "inherit" });
execFileSync(bindgen, ["--target", "experimental-nodejs-module", "--out-dir", out,
  `target/${target}/release/glance.wasm`], { stdio: "inherit" });
