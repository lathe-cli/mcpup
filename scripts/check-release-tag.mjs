#!/usr/bin/env node
import { appendFileSync } from "node:fs";
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";

const tag = process.env.RELEASE_TAG ?? process.env.GITHUB_REF_NAME;
if (!tag?.startsWith("v")) throw new Error(`Invalid release tag: ${tag}`);
const version = tag.slice(1);
if (
  !/^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(?:-(alpha|beta|rc)\.([1-9][0-9]*))?$/.exec(
    version,
  )
) {
  throw new Error(`Invalid release version: ${version}`);
}
const cargo = readFileSync(new URL("../rust/Cargo.toml", import.meta.url), "utf8");
const crateVersion = cargo.match(/^version = "([^"]+)"$/m)?.[1];
if (crateVersion !== version) {
  throw new Error(`rust/Cargo.toml version ${crateVersion} != tag version ${version}`);
}
const git = (...args) => execFileSync("git", args, { encoding: "utf8" }).trim();
if (git("rev-parse", "HEAD") !== git("rev-parse", `refs/tags/${tag}^{commit}`)) {
  throw new Error(`HEAD does not match release tag: ${tag}`);
}
if (process.env.GITHUB_OUTPUT) {
  appendFileSync(
    process.env.GITHUB_OUTPUT,
    `version=${version}\nis_prerelease=${version.includes("-")}\n`,
  );
}
console.log(`Release versions match: ${tag} (crate ${crateVersion})`);
