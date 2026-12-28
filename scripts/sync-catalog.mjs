#!/usr/bin/env node
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const defaultRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const args = process.argv.slice(2);
const rootFlag = args.indexOf("--root");
const root =
  rootFlag !== -1 && args[rootFlag + 1] ? path.resolve(args[rootFlag + 1]) : defaultRoot;
const check = args.includes("--check");

const specPath = path.join(root, "spec", "hosts.json");
const generatedPath = path.join(root, "rust", "src", "hosts.generated.json");
const generated = `${JSON.stringify(JSON.parse(fs.readFileSync(specPath, "utf8")), null, 2)}\n`;

if (check) {
  let current = "";
  try {
    current = fs.readFileSync(generatedPath, "utf8");
  } catch {}
  if (current !== generated) {
    console.error(`${generatedPath} drifted from ${specPath}; regenerate it with:`);
    console.error("  node scripts/sync-catalog.mjs");
    process.exit(1);
  }
} else {
  fs.writeFileSync(generatedPath, generated);
}
