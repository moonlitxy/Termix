#!/usr/bin/env node
import {
  chmodSync,
  cpSync,
  existsSync,
  mkdirSync,
  readFileSync,
  readdirSync,
  rmSync,
} from "node:fs";
import { basename, dirname, join, resolve } from "node:path";
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const sourceRoot = join(root, "plugins", "harnesses");
const outputRoot = join(root, "src-tauri", "resources", "harness-plugins");

mkdirSync(outputRoot, { recursive: true });

const plugins = readdirSync(sourceRoot, { withFileTypes: true })
  .filter((entry) => entry.isDirectory())
  .map((entry) => join(sourceRoot, entry.name))
  .filter((dir) => existsSync(join(dir, "harness.json")));

for (const pluginDir of plugins) {
  const manifest = JSON.parse(
    readFileSync(join(pluginDir, "harness.json"), "utf8")
  );
  const target = join(outputRoot, manifest.id);
  rmSync(target, { recursive: true, force: true });
  mkdirSync(target, { recursive: true });

  if (manifest.protocol === "acp") {
    for (const entry of readdirSync(pluginDir, { withFileTypes: true })) {
      if (entry.isFile()) {
        cpSync(join(pluginDir, entry.name), join(target, entry.name));
      }
    }
    console.log(`[harness] staged ACP plugin ${manifest.id}`);
    continue;
  }

  const adapterDir = join(pluginDir, "adapter");
  if (!existsSync(join(adapterDir, "Cargo.toml"))) {
    throw new Error(`missing adapter for plugin ${manifest.id}`);
  }
  const result = spawnSync(
    "cargo",
    [
      "build",
      "--release",
      "--manifest-path",
      join(adapterDir, "Cargo.toml"),
    ],
    { stdio: "inherit" }
  );
  if (result.status !== 0) {
    process.exit(result.status ?? 1);
  }

  const command = manifest.adapter?.command;
  if (!command) {
    throw new Error(`missing adapter.command for plugin ${manifest.id}`);
  }
  let binary = join(
    adapterDir,
    "target",
    "release",
    basename(command)
  );
  if (!existsSync(binary) && existsSync(`${binary}.exe`)) {
    binary = `${binary}.exe`;
  }
  if (!existsSync(binary)) {
    throw new Error(`adapter binary not found: ${binary}`);
  }

  const binDir = join(target, "bin");
  mkdirSync(binDir, { recursive: true });
  const stagedBinary = join(binDir, basename(binary));
  cpSync(binary, stagedBinary);
  if (process.platform !== "win32") {
    chmodSync(stagedBinary, 0o755);
  }
  for (const file of ["harness.json", "versions.json"]) {
    if (existsSync(join(pluginDir, file))) {
      cpSync(join(pluginDir, file), join(target, file));
    }
  }
  console.log(`[harness] staged plugin ${manifest.id}`);
}
