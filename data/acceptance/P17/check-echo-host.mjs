#!/usr/bin/env node
// P17-D acceptance checker: echo-host manifest contract + JSON-RPC protocol smoke.
//
// Usage: node data/acceptance/P17/check-echo-host.mjs [repo-root]
//
// It does not need a running WitCode host: it spawns the fixture directly with
// the declared `extension.host.args` and drives initialize / call / subscribe /
// shutdown / strict-schema failures / --crash. Any mismatch exits non-zero.

import { spawn } from "node:child_process";
import { readFileSync, statSync } from "node:fs";
import path from "node:path";
import readline from "node:readline";
import { fileURLToPath } from "node:url";

const scriptDir = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(process.argv[2] ?? path.join(scriptDir, "..", "..", ".."));
const pluginDir = path.join(repoRoot, "test", "plugins", "echo-host");
const manifestPath = path.join(pluginDir, "plugin.json");
const hostPath = path.join(pluginDir, "host.mjs");

const failures = [];
const checks = [];
const KNOWN_GRANTS = new Set([
  "sessions.read",
  "sessions.write",
  "sessions.fullAccess",
  "notifications",
  "ui_slots",
  "mcp",
]);

function check(label, condition, detail = "") {
  checks.push(label);
  if (!condition) {
    failures.push(detail ? `${label}: ${detail}` : label);
  }
}

function fail(label, detail) {
  failures.push(detail ? `${label}: ${detail}` : label);
}

function assert(condition, message) {
  if (!condition) {
    throw new Error(message);
  }
}

function readJson(file) {
  return JSON.parse(readFileSync(file, "utf8"));
}

function isPlainObject(value) {
  return value !== null && typeof value === "object" && !Array.isArray(value);
}

function compatibleWithHost(range, host) {
  const [hostMajor, hostMinor] = host.split(".").map(Number);
  const trimmed = String(range).trim();
  if (/^\d+\.\d+\.\d+$/.test(trimmed)) {
    return trimmed === host;
  }
  const match = /^\^(\d+)\.(\d+)\.(\d+)$/.exec(trimmed);
  if (!match) {
    return false;
  }
  const [, major, minor] = match.map(Number);
  return major === hostMajor && minor === hostMinor;
}

function validateManifest() {
  const manifest = readJson(manifestPath);
  const dirName = path.basename(pluginDir);

  check("plugin.json name is echo-host", manifest.name === "echo-host", JSON.stringify(manifest.name));
  check("plugin directory name equals manifest name", dirName === manifest.name, `${dirName} != ${manifest.name}`);
  check(
    "plugin version is MAJOR.MINOR.PATCH",
    typeof manifest.version === "string" && /^\d+\.\d+\.\d+$/.test(manifest.version),
    JSON.stringify(manifest.version),
  );
  check("extension is present", isPlainObject(manifest.extension), "extension missing");

  const extension = manifest.extension ?? {};
  check(
    "extension.engines.witcode is compatible with 0.1.0",
    typeof extension.engines?.witcode === "string" && compatibleWithHost(extension.engines.witcode, "0.1.0"),
    JSON.stringify(extension.engines?.witcode),
  );

  const main = extension.main;
  check("extension.main is a string", typeof main === "string" && main.length > 0, JSON.stringify(main));
  if (typeof main === "string") {
    const normalized = main.replaceAll("\\", "/");
    check("extension.main is relative", !path.isAbsolute(main) && !/^[A-Za-z]:/.test(main), main);
    check(
      "extension.main has no traversal segments",
      !normalized.split("/").includes(".."),
      main,
    );
    const resolved = path.resolve(pluginDir, main);
    const relative = path.relative(pluginDir, resolved);
    check(
      "extension.main stays inside the plugin directory",
      relative !== "" && !relative.startsWith("..") && !path.isAbsolute(relative),
      resolved,
    );
    let fileStat = null;
    try {
      fileStat = statSync(resolved);
    } catch {
      // Reported below.
    }
    check("extension.main exists", fileStat !== null && fileStat.isFile(), resolved);
  }

  const hostArgs = extension.host?.args;
  check(
    "extension.host.args is an array of strings",
    Array.isArray(hostArgs) && hostArgs.every((arg) => typeof arg === "string"),
    JSON.stringify(hostArgs),
  );
  check(
    "extension.host.args declares the fixture flag",
    Array.isArray(hostArgs) && hostArgs.includes("--fixture"),
    JSON.stringify(hostArgs),
  );

  check("extension.grants is an array", Array.isArray(extension.grants), JSON.stringify(extension.grants));
  for (const [index, grant] of (extension.grants ?? []).entries()) {
    const raw = typeof grant === "string"
      ? grant
      : grant && (grant.id ?? grant.capability ?? grant.name);
    check(
      `grant #${index} is a known plugin grant`,
      typeof raw === "string" && KNOWN_GRANTS.has(raw),
      JSON.stringify(grant),
    );
  }

  check("host.mjs exists", statSync(hostPath).isFile(), hostPath);
  const hostSource = readFileSync(hostPath, "utf8");
  for (const token of [
    "initialize",
    "capability/call",
    "capability/subscribe",
    "shutdown",
    "--crash",
    "ready",
    "event",
    "protocolVersion",
  ]) {
    check(`host.mjs implements ${token}`, hostSource.includes(token));
  }
  check("host.mjs writes diagnostics to stderr", hostSource.includes("process.stderr.write"));
  check("host.mjs does not use console.log", !hostSource.includes("console.log"));

  return { manifest, main };
}

class PluginClient {
  constructor(extraArgs = []) {
    this.child = spawn(process.execPath, [hostPath, ...extraArgs], {
      cwd: pluginDir,
      stdio: ["pipe", "pipe", "pipe"],
      windowsHide: true,
    });
    this.nextId = 1;
    this.pending = new Map();
    this.notifications = [];
    this.waiters = [];
    this.stderr = "";
    this.stdoutLines = [];

    this.exitPromise = new Promise((resolve) => {
      this.child.on("exit", (code, signal) => resolve({ code, signal }));
    });
    this.child.stderr.on("data", (chunk) => {
      this.stderr += chunk.toString("utf8");
    });

    const rl = readline.createInterface({ input: this.child.stdout, crlfDelay: Infinity });
    rl.on("line", (line) => {
      this.stdoutLines.push(line);
      let message;
      try {
        message = JSON.parse(line);
      } catch {
        this.rejectAll(new Error(`non-JSON stdout line: ${line}`));
        return;
      }
      if (Object.prototype.hasOwnProperty.call(message, "id") && (message.result !== undefined || message.error !== undefined)) {
        const waiter = this.pending.get(message.id);
        if (waiter) {
          this.pending.delete(message.id);
          clearTimeout(waiter.timer);
          waiter.resolve(message);
        }
        return;
      }
      this.notifications.push(message);
      for (const waiter of [...this.waiters]) {
        if (waiter.method === message.method && waiter.predicate(message)) {
          clearTimeout(waiter.timer);
          this.waiters.splice(this.waiters.indexOf(waiter), 1);
          waiter.resolve(message);
        }
      }
    });
  }

  request(method, params, timeoutMs = 5000) {
    const id = this.nextId++;
    const payload = { jsonrpc: "2.0", id, method };
    if (params !== undefined) {
      payload.params = params;
    }
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(id);
        reject(new Error(`timeout waiting for ${method} (id ${id}); stderr: ${this.stderr.trim()}`));
      }, timeoutMs);
      this.pending.set(id, { resolve, reject, timer });
      this.child.stdin.write(`${JSON.stringify(payload)}\n`);
    });
  }

  waitNotification(method, predicate = () => true, timeoutMs = 5000) {
    const existing = this.notifications.find((message) => message.method === method && predicate(message));
    if (existing) {
      return Promise.resolve(existing);
    }
    return new Promise((resolve, reject) => {
      const waiter = {
        method,
        predicate,
        resolve: (message) => {
          this.notifications.splice(this.notifications.indexOf(message), 1);
          resolve(message);
        },
        timer: setTimeout(() => {
          this.waiters.splice(this.waiters.indexOf(waiter), 1);
          reject(new Error(`timeout waiting for ${method} notification; stderr: ${this.stderr.trim()}`));
        }, timeoutMs),
      };
      this.waiters.push(waiter);
    });
  }

  rejectAll(error) {
    for (const waiter of this.pending.values()) {
      clearTimeout(waiter.timer);
      waiter.reject(error);
    }
    this.pending.clear();
    for (const waiter of this.waiters) {
      clearTimeout(waiter.timer);
      waiter.reject(error);
    }
    this.waiters = [];
  }

  async close() {
    if (this.child.exitCode === null && this.child.signalCode === null) {
      this.child.kill();
    }
    await this.exitPromise;
  }
}

function expectResult(label, response) {
  check(`${label} returns a result`, response && response.result !== undefined, JSON.stringify(response));
  return response?.result;
}

function expectError(label, response, code) {
  check(`${label} returns a JSON-RPC error`, response && response.error !== undefined, JSON.stringify(response));
  if (response?.error) {
    check(`${label} error code is ${code}`, response.error.code === code, JSON.stringify(response.error));
  }
}

async function protocolSmoke(manifest) {
  const args = manifest.extension?.host?.args ?? [];
  const client = new PluginClient(args);
  try {
    // Before initialize the fixture must reject calls.
    const early = await client.request("capability/call", {
      requestId: 90,
      capability: "echo",
      payload: { too: "early" },
    });
    expectError("call before initialize", early, -32600);

    const init = await client.request("initialize", {
      hostVersion: "0.1.0",
      pluginId: "echo-host",
      grants: ["sessions.read", "notifications"],
    });
    const initResult = expectResult("initialize", init);
    check(
      'initialize protocolVersion is "1"',
      initResult?.protocolVersion === "1",
      JSON.stringify(initResult),
    );
    check(
      "initialize advertises echo capabilities",
      Array.isArray(initResult?.capabilities) &&
        initResult.capabilities.includes("echo") &&
        initResult.capabilities.includes("echo.events"),
      JSON.stringify(initResult?.capabilities),
    );

    const ready = await client.waitNotification("ready");
    check(
      'ready notification protocolVersion is "1"',
      ready.params?.protocolVersion === "1",
      JSON.stringify(ready),
    );

    const callPayload = { hello: "world", nested: [1, 2, 3], ok: true };
    const call = await client.request("capability/call", {
      requestId: 101,
      capability: "echo",
      payload: callPayload,
    });
    const callResult = expectResult("capability/call echo", call);
    check("capability/call echoes requestId", callResult?.requestId === 101, JSON.stringify(callResult));
    check("capability/call reports ok", callResult?.ok === true, JSON.stringify(callResult));
    check(
      "capability/call echoes payload",
      JSON.stringify(callResult?.payload?.echo) === JSON.stringify(callPayload),
      JSON.stringify(callResult?.payload),
    );

    const unknown = await client.request("capability/call", {
      requestId: 102,
      capability: "filesystem.read",
      payload: {},
    });
    const unknownResult = expectResult("unknown capability", unknown);
    check("unknown capability is a capability-level error", unknownResult?.ok === false, JSON.stringify(unknownResult));
    check(
      "unknown capability carries a string error",
      typeof unknownResult?.error === "string" && unknownResult.error.includes("does not provide"),
      JSON.stringify(unknownResult?.error),
    );

    const subscribe = await client.request("capability/subscribe", {
      requestId: 201,
      capability: "echo.events",
      filter: { intervalMs: 20, label: "smoke" },
    });
    const subscribeResult = expectResult("capability/subscribe", subscribe);
    check(
      "subscribe echoes requestId",
      subscribeResult?.requestId === 201,
      JSON.stringify(subscribeResult),
    );
    const subscriptionId = subscribeResult?.subscriptionId;
    check(
      "subscribe returns a numeric subscriptionId",
      typeof subscriptionId === "number" && Number.isFinite(subscriptionId),
      JSON.stringify(subscriptionId),
    );

    const firstEvent = await client.waitNotification(
      "event",
      (message) => message.params?.subscriptionId === subscriptionId && message.params?.payload?.seq === 1,
      3000,
    );
    const secondEvent = await client.waitNotification(
      "event",
      (message) => message.params?.subscriptionId === subscriptionId && message.params?.payload?.seq === 2,
      3000,
    );
    check(
      "events echo the subscription filter",
      firstEvent.params?.payload?.filter?.label === "smoke",
      JSON.stringify(firstEvent.params?.payload),
    );
    check(
      "events keep increasing sequence numbers",
      secondEvent.params?.payload?.seq === 2,
      JSON.stringify(secondEvent.params?.payload),
    );

    const badMethod = await client.request("capability/unknown", {});
    expectError("unknown method", badMethod, -32601);

    const badField = await client.request("capability/call", {
      requestId: 103,
      capability: "echo",
      payload: {},
      extra: true,
    });
    expectError("unknown params field", badField, -32602);

    const duplicateInit = await client.request("initialize", {
      hostVersion: "0.1.0",
      pluginId: "echo-host",
      grants: [],
    });
    expectError("duplicate initialize", duplicateInit, -32600);

    const shutdown = await client.request("shutdown", {});
    check("shutdown returns an empty result", isPlainObject(shutdown?.result) && Object.keys(shutdown.result).length === 0, JSON.stringify(shutdown));
    const exit = await Promise.race([
      client.exitPromise,
      new Promise((resolve) => setTimeout(() => resolve({ code: "timeout" }), 3000)),
    ]);
    check("shutdown exits with code 0", exit.code === 0, JSON.stringify(exit));
  } finally {
    await client.close();
  }
}

async function crashSmoke() {
  const client = new PluginClient(["--crash"]);
  try {
    const exit = await Promise.race([
      client.exitPromise,
      new Promise((resolve) => setTimeout(() => resolve({ code: "timeout" }), 3000)),
    ]);
    check("--crash exits non-zero", typeof exit.code === "number" && exit.code !== 0, JSON.stringify(exit));
    check("--crash writes no protocol on stdout", client.stdoutLines.length === 0, JSON.stringify(client.stdoutLines));
    check("--crash reports on stderr", client.stderr.includes("--crash"), client.stderr.trim());
  } finally {
    await client.close();
  }
}

async function main() {
  const { manifest } = validateManifest();
  if (failures.length === 0) {
    await protocolSmoke(manifest);
    await crashSmoke();
  }

  if (failures.length > 0) {
    console.error(`[P17] echo-host check FAILED (${checks.length} checks):`);
    for (const failure of failures) {
      console.error(`  - ${failure}`);
    }
    process.exit(1);
  }
  console.log(`[P17] echo-host manifest/protocol OK (${checks.length} checks)`);
}

main().catch((error) => {
  console.error(`[P17] echo-host check FAILED: ${error instanceof Error ? error.stack ?? error.message : error}`);
  process.exit(1);
});
