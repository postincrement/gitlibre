#!/usr/bin/env node
/**
 * Download the pinned Cursor SDK bridge binary for the current platform.
 * Safe to re-run: skips work when the binary is already present.
 */
import { createHash } from "node:crypto";
import { createWriteStream, existsSync, mkdirSync, chmodSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { pipeline } from "node:stream/promises";
import { fileURLToPath } from "node:url";
import { execFileSync } from "node:child_process";

const VERSION = "1.7.0";
const ROOT = join(dirname(fileURLToPath(import.meta.url)), "..");
const DEST_DIR = join(ROOT, "src-tauri", "binaries");
const DEST = join(
  DEST_DIR,
  process.platform === "win32" ? "cursor-sdk-bridge.exe" : "cursor-sdk-bridge",
);

const ASSETS = {
  "darwin-arm64": {
    name: "cursor-sdk-bridge-standalone-darwin-arm64.tar.gz",
    sha256: "c43dd0776b674f6c6641680706a136c301994361608b458f86dba5d62b6af969",
  },
  "darwin-x64": {
    name: "cursor-sdk-bridge-standalone-darwin-x64.tar.gz",
    sha256: "9b19b178aedd9b9478d05ec35ed547e9eb632192500549d6b2ab6100dbfc1eab",
  },
  "linux-arm64": {
    name: "cursor-sdk-bridge-standalone-linux-arm64.tar.gz",
    sha256: "ad5c3d9d2e7e9f1a1494ebdd813698d9029331b097c3c2463694407dbf64cb07",
  },
  "linux-x64": {
    name: "cursor-sdk-bridge-standalone-linux-x64.tar.gz",
    sha256: "744806cb49393a9bf1c8ac6a5fc3bad40690e4a460ecf2883da936776e4f3f6a",
  },
  "win32-x64": {
    name: "cursor-sdk-bridge-standalone-win32-x64.tar.gz",
    sha256: "be858b9e2ef82b57423a177bb703ef79ba90ba2056d592a2e62e1d384d0d2da3",
  },
};

function platformKey() {
  const arch = process.arch === "arm64" ? "arm64" : "x64";
  if (process.platform === "darwin") return `darwin-${arch}`;
  if (process.platform === "linux") return `linux-${arch}`;
  if (process.platform === "win32") return "win32-x64";
  throw new Error(`Unsupported platform: ${process.platform}/${process.arch}`);
}

async function download(url, dest) {
  const response = await fetch(url);
  if (!response.ok || !response.body) {
    throw new Error(`Download failed (${response.status}): ${url}`);
  }
  await pipeline(response.body, createWriteStream(dest));
}

function sha256File(path) {
  const hash = createHash("sha256");
  const data = execFileSync("cat", [path]);
  hash.update(data);
  return hash.digest("hex");
}

async function main() {
  if (existsSync(DEST)) {
    console.log(`Cursor SDK bridge already present at ${DEST}`);
    return;
  }
  const asset = ASSETS[platformKey()];
  if (!asset) throw new Error(`No bridge asset for ${platformKey()}`);
  mkdirSync(DEST_DIR, { recursive: true });
  const archive = join(tmpdir(), asset.name);
  const url = `https://github.com/cursor/sdk-bridge/releases/download/v${VERSION}/${asset.name}`;
  console.log(`Downloading ${url}`);
  await download(url, archive);
  const digest = sha256File(archive);
  if (digest !== asset.sha256) {
    throw new Error(`Checksum mismatch for ${asset.name}: ${digest}`);
  }
  const extractDir = join(tmpdir(), `cursor-sdk-bridge-${VERSION}`);
  mkdirSync(extractDir, { recursive: true });
  execFileSync("tar", ["-xzf", archive, "-C", extractDir], { stdio: "inherit" });
  const extracted = join(
    extractDir,
    "bin",
    process.platform === "win32" ? "cursor-sdk-bridge.exe" : "cursor-sdk-bridge",
  );
  execFileSync("cp", [extracted, DEST]);
  if (process.platform !== "win32") chmodSync(DEST, 0o755);
  console.log(`Installed Cursor SDK bridge to ${DEST}`);
}

main().catch((err) => {
  console.error(err instanceof Error ? err.message : err);
  process.exit(1);
});
