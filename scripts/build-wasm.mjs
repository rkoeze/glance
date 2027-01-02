import { execFileSync } from "node:child_process";
import { copyFileSync, existsSync } from "node:fs";
import { homedir } from "node:os";
import { resolve } from "node:path";

const target = "wasm32-unknown-unknown";
const feature = process.argv.includes("--metrics") ? "metrics"
  : process.argv.includes("--benchmarks") ? "benchmarks" : undefined;
const out = feature === "metrics" ? "target/instrumented" : feature ? "target/benchmarks" : "target/node/pkg";
const bindgen = existsSync("target/bin/wasm-bindgen") ? "target/bin/wasm-bindgen" : "wasm-bindgen";

// Rust embeds dependency paths in panic messages. Keep local paths out of the shipped Wasm.
const cargoHome = resolve(process.env.CARGO_HOME || `${homedir()}/.cargo`);
const flags = process.env.CARGO_ENCODED_RUSTFLAGS ?? process.env.RUSTFLAGS?.trim().replace(/\s+/g, "\x1f");
process.env.CARGO_ENCODED_RUSTFLAGS = [flags, `--remap-path-prefix=${cargoHome}=/cargo`].filter(Boolean).join("\x1f");

execFileSync("cargo", ["build", "--release", "--locked", "--target", target,
  ...(feature ? ["--features", feature] : [])], { stdio: "inherit" });
execFileSync(bindgen, ["--target", "experimental-nodejs-module", "--remove-name-section", "--out-dir", out,
  `target/${target}/release/glance.wasm`], { stdio: "inherit" });

if (!feature) {
  execFileSync("tsc", ["-p", "node"], { stdio: "inherit" });
  copyFileSync("node/THIRD-PARTY.md", "target/node/THIRD-PARTY.md");
}
