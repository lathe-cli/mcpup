import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { spawnSync } from "node:child_process";

export function allowedEnvForCatalog(catalog) {
  const names = new Set();
  for (const host of catalog.hosts ?? []) {
    for (const name of Object.keys(host.env ?? {})) names.add(name);
    for (const source of host.sources ?? []) {
      if (source.whenEnvSet) names.add(source.whenEnvSet);
      if (source.whenEnvUnset) names.add(source.whenEnvUnset);
    }
  }
  return names;
}

const catalog = JSON.parse(
  fs.readFileSync(new URL("../spec/hosts.json", import.meta.url), "utf8"),
);
const ALLOWED_ENV = allowedEnvForCatalog(catalog);

const SAFE_SANDBOX_SEGMENT = /^[A-Za-z0-9._@+-]+$/;

function isSafeSandboxRelative(rel) {
  if (typeof rel !== "string" || rel.length === 0) return false;
  return rel
    .split("/")
    .every(
      (segment) =>
        segment !== "." && segment !== ".." && SAFE_SANDBOX_SEGMENT.test(segment),
    );
}

function resolveInside(root, rel, label) {
  if (!isSafeSandboxRelative(rel)) {
    throw new Error(`${label}: unsafe sandbox path ${JSON.stringify(rel)}`);
  }
  const target = path.resolve(root, rel);
  const relative = path.relative(root, target);
  if (
    relative === "" ||
    relative === ".." ||
    relative.startsWith(`..${path.sep}`) ||
    path.isAbsolute(relative)
  ) {
    throw new Error(`${label}: sandbox path escapes root: ${JSON.stringify(rel)}`);
  }
  return target;
}

function canonicalRelative(root, target, label) {
  const realRoot = fs.realpathSync(root);
  let cursor = target;
  const tail = [];
  while (!fs.existsSync(cursor)) {
    const parent = path.dirname(cursor);
    if (parent === cursor) break;
    tail.unshift(path.basename(cursor));
    cursor = parent;
  }
  const real = path.resolve(fs.realpathSync(cursor), ...tail);
  const relative = path.relative(realRoot, real);
  if (
    relative === "" ||
    relative === ".." ||
    relative.startsWith(`..${path.sep}`) ||
    path.isAbsolute(relative)
  ) {
    throw new Error(`${label}: sandbox path escapes root: ${JSON.stringify(relative)}`);
  }
  return relative;
}

function assertNotBin(root, target, rel, label) {
  if (path.relative(root, target).split(path.sep)[0].toLowerCase() === "bin") {
    throw new Error(`${label}: sandbox path must not use bin: ${JSON.stringify(rel)}`);
  }
  if (canonicalRelative(root, target, label).split(path.sep)[0].toLowerCase() === "bin") {
    throw new Error(`${label}: sandbox path must not use bin: ${JSON.stringify(rel)}`);
  }
}

function resolveSandboxPath(root, rel, label) {
  const target = resolveInside(root, rel, label);
  assertNotBin(root, target, rel, label);
  return target;
}

const UNSAFE_ENV_VALUE =
  /[\u0000-\u001f\u007f-\u009f\u061c\u200b-\u200f\u2028-\u202e\u2060-\u206f\ufeff\ufff9-\ufffb]/;

function sandboxEnvValue(root, name, value) {
  if (typeof value !== "string") {
    throw new Error(`sandbox.env.${name}: value must be a string`);
  }
  if (value !== value.trim() || UNSAFE_ENV_VALUE.test(value)) {
    throw new Error(`sandbox.env.${name}: unsafe environment path ${JSON.stringify(value)}`);
  }
  if (value === "") return value;
  if (value.includes("\\") || value.includes("//") || /^[A-Za-z]:/.test(value)) {
    throw new Error(`sandbox.env.${name}: unsafe environment path ${JSON.stringify(value)}`);
  }
  if (value.includes("{sandbox}")) {
    if (!value.startsWith("{sandbox}/")) {
      throw new Error(`sandbox.env.${name}: sandbox path must start with {sandbox}/`);
    }
    const relative = value.slice("{sandbox}/".length);
    return resolveSandboxPath(root, relative, `sandbox.env.${name}`);
  }
  if (value.startsWith("~")) {
    if (value !== "~" && !value.startsWith("~/")) {
      throw new Error(`sandbox.env.${name}: unsafe environment path ${JSON.stringify(value)}`);
    }
    if (value.split("/").some((segment) => segment === "." || segment === "..")) {
      throw new Error(`sandbox.env.${name}: unsafe environment path ${JSON.stringify(value)}`);
    }
    return value;
  }
  if (
    path.isAbsolute(value) ||
    value.split("/").some((segment) => segment === "." || segment === "..")
  ) {
    throw new Error(`sandbox.env.${name}: unsafe environment path ${JSON.stringify(value)}`);
  }
  return value;
}

const SAFE_BASENAME = /^[A-Za-z0-9._@+-]+$/;

function basenameInside(dir, name, label) {
  if (
    typeof name !== "string" ||
    name.length === 0 ||
    name === "." ||
    name === ".." ||
    !SAFE_BASENAME.test(name)
  ) {
    throw new Error(`${label}: unsafe stub name ${JSON.stringify(name)}`);
  }
  return path.join(dir, name);
}

function deepEqual(a, b) {
  if (a === b) return true;
  if (typeof a !== typeof b) return false;
  if (a === null || b === null) return false;
  if (Array.isArray(a) || Array.isArray(b)) {
    if (!Array.isArray(a) || !Array.isArray(b) || a.length !== b.length) return false;
    return a.every((item, index) => deepEqual(item, b[index]));
  }
  if (typeof a === "object") {
    const keysA = Object.keys(a);
    const keysB = Object.keys(b);
    if (keysA.length !== keysB.length) return false;
    return keysA.every((key) => Object.hasOwn(b, key) && deepEqual(a[key], b[key]));
  }
  return false;
}

function show(value) {
  return JSON.stringify(value);
}

export function loadCases(casesDir) {
  return fs
    .readdirSync(casesDir)
    .filter((name) => name.endsWith(".json"))
    .sort()
    .map((file) => ({
      file,
      data: JSON.parse(fs.readFileSync(path.join(casesDir, file), "utf8")),
    }));
}

function stubSource(name) {
  return `const fs = require("node:fs");
const path = require("node:path");
const cfg = JSON.parse(fs.readFileSync(process.env.MCPUP_STUB_CONFIG, "utf8"));
const name = ${JSON.stringify(name)};
const spec = cfg.stubs[name] || {};
let choice = spec;
if (Array.isArray(spec.responses) && spec.responses.length > 0) {
  const counterPath = path.join(cfg.counterDir, "stub-count-" + name);
  let count = 0;
  try { count = parseInt(fs.readFileSync(counterPath, "utf8"), 10) || 0; } catch {}
  fs.writeFileSync(counterPath, String(count + 1));
  choice = spec.responses[Math.min(count, spec.responses.length - 1)];
}
let stdin = "";
try { stdin = fs.readFileSync(0, "utf8"); } catch {}
fs.appendFileSync(cfg.log, JSON.stringify({ argv: [name, ...process.argv.slice(2)], stdin }) + "\\n");
if (choice.stdout) process.stdout.write(choice.stdout);
if (choice.stderr) process.stderr.write(choice.stderr);
process.exit(choice.code || 0);
`;
}

function readStubLog(logPath) {
  if (!fs.existsSync(logPath)) return [];
  return fs
    .readFileSync(logPath, "utf8")
    .split("\n")
    .filter((line) => line.trim().length > 0)
    .map((line) => {
      const entry = JSON.parse(line);
      return { argv: entry.argv, stdin: entry.stdin ?? "" };
    });
}

export function runCase(binary, caseData, options = {}) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "mcpup-case-"));
  const failures = [];
  const sandbox = caseData.sandbox ?? {};
  try {
    fs.mkdirSync(path.join(root, "home"), { recursive: true });
    const binDir = path.join(root, "bin");
    fs.mkdirSync(binDir, { recursive: true });
    const cwd = resolveSandboxPath(root, sandbox.cwd ?? "cwd", "sandbox.cwd");
    fs.mkdirSync(cwd, { recursive: true });
    for (const [rel, content] of Object.entries(sandbox.files ?? {})) {
      const target = resolveSandboxPath(root, rel, "sandbox.files");
      fs.mkdirSync(path.dirname(target), { recursive: true });
      fs.writeFileSync(target, content);
    }
    for (const [rel, mode] of Object.entries(sandbox.fileModes ?? {})) {
      const target = resolveSandboxPath(root, rel, "sandbox.fileModes");
      if (!Number.isInteger(mode) || mode < 0 || mode > 0o666 || (mode & 0o111) !== 0) {
        throw new Error(`sandbox.fileModes: invalid mode ${show(mode)} for ${JSON.stringify(rel)}`);
      }
      fs.chmodSync(target, mode);
    }
    for (const rel of sandbox.dirs ?? []) {
      fs.mkdirSync(resolveSandboxPath(root, rel, "sandbox.dirs"), { recursive: true });
    }
    for (const [rel, targetRel] of Object.entries(sandbox.symlinks ?? {})) {
      const linkPath = resolveSandboxPath(root, rel, "sandbox.symlinks");
      const targetPath = resolveInside(root, targetRel, "sandbox.symlinks target");
      assertNotBin(root, targetPath, targetRel, "sandbox.symlinks target");
      fs.mkdirSync(path.dirname(linkPath), { recursive: true });
      fs.mkdirSync(path.dirname(targetPath), { recursive: true });
      fs.symlinkSync(path.relative(path.dirname(linkPath), targetPath), linkPath);
    }
    const stubConfigPath = path.join(root, "stub-config.json");
    const logPath = path.join(root, "stub-log.jsonl");
    const stubs = sandbox.stubs ?? {};
    fs.writeFileSync(
      stubConfigPath,
      JSON.stringify({ stubs, log: logPath, counterDir: root }),
    );
    for (const name of Object.keys(stubs)) {
      const stubPath = basenameInside(binDir, name, "sandbox.stubs");
      fs.writeFileSync(stubPath, `#!${process.execPath}\n${stubSource(name)}`, {
        mode: 0o755,
      });
    }
    const env = {
      HOME: path.join(root, "home"),
      PATH: binDir,
      TMPDIR: root,
      MCPUP_STUB_CONFIG: stubConfigPath,
    };
    const allowedEnv = options.allowedEnv ?? ALLOWED_ENV;
    for (const [name, value] of Object.entries(sandbox.env ?? {})) {
      if (!allowedEnv.has(name)) {
        throw new Error(`sandbox.env: ${JSON.stringify(name)} is not a catalog environment variable`);
      }
      env[name] = sandboxEnvValue(root, name, value);
    }
    for (const name of sandbox.unsetEnv ?? []) {
      if (!allowedEnv.has(name)) {
        throw new Error(`sandbox.unsetEnv: ${JSON.stringify(name)} is not a catalog environment variable`);
      }
      delete env[name];
    }
    if (options.faultDrop) {
      env.MCPUP_FAULT_DROP = options.faultDrop;
    }
    const request = { operation: caseData.operation, ...caseData.request };
    const run = spawnSync(binary, ["conformance", JSON.stringify(request)], {
      cwd,
      env,
      input: sandbox.terminalInput ?? "",
      encoding: "utf8",
      timeout: 20000,
    });
    const expected = caseData.expected ?? {};
    const expectedExit = expected.exitCode ?? 0;
    if (run.error) {
      failures.push(`spawn failed: ${run.error.message}`);
      return { passed: false, failures, response: null, sandboxRoot: root };
    }
    if (run.status !== expectedExit) {
      failures.push(`exit code ${run.status}, expected ${expectedExit}`);
    }
    let response;
    try {
      response = JSON.parse(run.stdout);
    } catch (error) {
      failures.push(
        `stdout is not JSON: ${error.message}\nstdout: ${run.stdout}\nstderr: ${run.stderr}`,
      );
      return { passed: false, failures, response: null, sandboxRoot: root };
    }
    for (const key of ["ok", "canceled", "error"]) {
      if (Object.hasOwn(expected, key) && !deepEqual(expected[key], response[key])) {
        failures.push(
          `response.${key} = ${show(response[key])}, expected ${show(expected[key])}`,
        );
      }
    }
    if (expected.results !== undefined) {
      const actualResults = response.results ?? [];
      if (actualResults.length !== expected.results.length) {
        failures.push(
          `result count ${actualResults.length}, expected ${expected.results.length}\nactual: ${show(actualResults)}`,
        );
      } else {
        expected.results.forEach((expectedResult, index) => {
          const actualResult = actualResults[index];
          for (const [key, value] of Object.entries(expectedResult)) {
            if (!deepEqual(value, actualResult[key])) {
              failures.push(
                `results[${index}].${key} = ${show(actualResult[key])}, expected ${show(value)} (${actualResult.host})`,
              );
            }
          }
        });
      }
    }
    for (const needle of expected.messagesContain ?? []) {
      if (!(response.messages ?? []).some((line) => line.includes(needle))) {
        failures.push(
          `messages do not contain ${show(needle)}: ${show(response.messages)}`,
        );
      }
    }
    for (const needle of expected.messagesNotContain ?? []) {
      if ((response.messages ?? []).some((line) => line.includes(needle))) {
        failures.push(
          `messages must not contain ${show(needle)}: ${show(response.messages)}`,
        );
      }
    }
    if (expected.commands !== undefined) {
      const actualCommands = readStubLog(logPath);
      const normalizedExpected = expected.commands.map((command) => ({
        argv: command.argv,
        stdin: command.stdin ?? "",
      }));
      if (!deepEqual(normalizedExpected, actualCommands)) {
        failures.push(
          `stub commands ${show(actualCommands)}, expected ${show(normalizedExpected)}`,
        );
      }
    }
    for (const [rel, content] of Object.entries(expected.files ?? {})) {
      const target = resolveInside(root, rel, "expected.files");
      if (!fs.existsSync(target)) {
        failures.push(`expected file ${rel} is missing`);
      } else if (fs.readFileSync(target, "utf8") !== content) {
        failures.push(
          `file ${rel} content mismatch:\n${fs.readFileSync(target, "utf8")}\nexpected:\n${content}`,
        );
      }
    }
    for (const [rel, mode] of Object.entries(expected.fileModes ?? {})) {
      const target = resolveInside(root, rel, "expected.fileModes");
      if (!fs.existsSync(target)) {
        failures.push(`expected file ${rel} is missing`);
      } else {
        const actual = fs.statSync(target).mode & 0o777;
        if (actual !== mode) {
          failures.push(`file ${rel} mode ${actual.toString(8)}, expected ${mode.toString(8)}`);
        }
      }
    }
    for (const [rel, value] of Object.entries(expected.json ?? {})) {
      const target = resolveInside(root, rel, "expected.json");
      if (!fs.existsSync(target)) {
        failures.push(`expected JSON file ${rel} is missing`);
        continue;
      }
      let actual;
      try {
        actual = JSON.parse(fs.readFileSync(target, "utf8"));
      } catch (error) {
        failures.push(`file ${rel} is not valid JSON: ${error.message}`);
        continue;
      }
      if (!deepEqual(actual, value)) {
        failures.push(
          `JSON file ${rel} mismatch:\nactual: ${show(actual)}\nexpected: ${show(value)}`,
        );
      }
    }
    for (const rel of expected.absent ?? []) {
      if (fs.existsSync(resolveInside(root, rel, "expected.absent"))) {
        failures.push(`path ${rel} should not exist`);
      }
    }
    for (const rel of expected.symlinks ?? []) {
      const target = resolveInside(root, rel, "expected.symlinks");
      if (!fs.existsSync(target) || !fs.lstatSync(target).isSymbolicLink()) {
        failures.push(`path ${rel} should remain a symlink`);
      }
    }
    return {
      passed: failures.length === 0,
      failures,
      response,
      commands: readStubLog(logPath),
      sandboxRoot: root,
    };
  } catch (error) {
    failures.push(`case error: ${error.message}`);
    return { passed: false, failures, response: null, sandboxRoot: root };
  } finally {
    if (!options.keepSandbox && failures.length === 0) {
      fs.rmSync(root, { recursive: true, force: true });
    } else if (!options.keepSandbox && !process.env.MCPUP_KEEP_SANDBOX) {
      fs.rmSync(root, { recursive: true, force: true });
    }
  }
}

export function runCases(binary, cases, options = {}) {
  const results = [];
  for (const item of cases) {
    const outcome = runCase(binary, item.data, options);
    results.push({ id: item.data.id, file: item.file, ...outcome });
  }
  return results;
}
