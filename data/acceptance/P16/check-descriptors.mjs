#!/usr/bin/env node
// Structural validation for test/runtimes/*/descriptor.json (P16).
// This mirrors the frozen contract in data/SPEC-v2.md §3.3 and
// data/decisions/0018-p16-external-runtime.md §1. It intentionally does not
// re-implement Rust regex compilation; the core integration test covers that.
import { readFileSync } from "node:fs";
import { resolve } from "node:path";

const ROOT = resolve(process.argv[2] ?? ".");
const FILES = [
  "test/runtimes/claude-code/descriptor.json",
  "test/runtimes/codex/descriptor.json",
  "test/runtimes/generic/descriptor.json",
];

const STATE_SOURCES = new Set(["hook", "osc", "screen", "process"]);
const STATUSES = new Set(["idle", "working", "blocked", "unknown"]);
const RESUME_KINDS = new Set(["id", "path"]);
const LOCATES = new Set(["session_path", "derived"]);

const failures = [];

function fail(file, message) {
  failures.push(`${file}: ${message}`);
}

function isStringArray(value, { nonEmpty = true } = {}) {
  return (
    Array.isArray(value) &&
    (!nonEmpty || value.length > 0) &&
    value.every((item) => typeof item === "string" && item.length > 0)
  );
}

function isPlainObject(value) {
  return value !== null && typeof value === "object" && !Array.isArray(value);
}

for (const relative of FILES) {
  const file = resolve(ROOT, relative);
  let descriptor;
  try {
    descriptor = JSON.parse(readFileSync(file, "utf8"));
  } catch (error) {
    fail(relative, `cannot parse JSON: ${error.message}`);
    continue;
  }

  if (!isPlainObject(descriptor)) {
    fail(relative, "descriptor must be a JSON object");
    continue;
  }

  if (typeof descriptor.id !== "string" || !/^[a-z0-9][a-z0-9-]*$/.test(descriptor.id)) {
    fail(relative, "id must match ^[a-z0-9][a-z0-9-]*$");
  }
  if (typeof descriptor.display_name !== "string" || descriptor.display_name.trim() === "") {
    fail(relative, "display_name must be a non-empty string");
  }
  if (!isStringArray(descriptor.tags, { nonEmpty: false })) {
    fail(relative, "tags must be an array of strings");
  }

  const detect = descriptor.detect;
  if (!isPlainObject(detect)) {
    fail(relative, "detect must be an object");
  } else {
    if (!isStringArray(detect.process_names)) {
      fail(relative, "detect.process_names must be a non-empty array of strings");
    }
    if (detect.env_hint != null && typeof detect.env_hint !== "string") {
      fail(relative, "detect.env_hint must be a string when present");
    }
  }

  const launch = descriptor.launch;
  if (!isPlainObject(launch)) {
    fail(relative, "launch must be an object");
  } else {
    if (!isStringArray(launch.argv)) {
      fail(relative, "launch.argv must be a non-empty array of strings");
    }
    if (launch.cwd !== "workspace") {
      fail(relative, 'launch.cwd must be "workspace"');
    }
  }

  if (descriptor.resume != null) {
    const resume = descriptor.resume;
    if (!isPlainObject(resume)) {
      fail(relative, "resume must be null or an object");
    } else {
      if (!RESUME_KINDS.has(resume.kind)) {
        fail(relative, "resume.kind must be id or path");
      }
      if (!isStringArray(resume.argv_template)) {
        fail(relative, "resume.argv_template must be a non-empty array of strings");
      } else if (!resume.argv_template.some((arg) => arg.includes("{session_ref}"))) {
        fail(relative, "resume.argv_template must contain {session_ref}");
      }
    }
  }

  const sources = descriptor.state_sources;
  if (!isStringArray(sources)) {
    fail(relative, "state_sources must be a non-empty array");
  } else {
    const seen = new Set();
    for (const source of sources) {
      if (!STATE_SOURCES.has(source)) {
        fail(relative, `state_sources contains unknown value: ${source}`);
      }
      if (seen.has(source)) {
        fail(relative, `state_sources contains duplicate: ${source}`);
      }
      seen.add(source);
    }
  }

  if (descriptor.screen_manifest != null) {
    const manifest = descriptor.screen_manifest;
    if (!isPlainObject(manifest)) {
      fail(relative, "screen_manifest must be null or an object");
    } else {
      if (typeof manifest.version !== "string" || manifest.version.trim() === "") {
        fail(relative, "screen_manifest.version must be a non-empty string");
      }
      if (!Array.isArray(manifest.rules) || manifest.rules.length === 0) {
        fail(relative, "screen_manifest.rules must be a non-empty array");
      } else {
        const ruleIds = new Set();
        for (const [index, rule] of manifest.rules.entries()) {
          if (!isPlainObject(rule)) {
            fail(relative, `screen rule[${index}] must be an object`);
            continue;
          }
          if (typeof rule.id !== "string" || rule.id.trim() === "") {
            fail(relative, `screen rule[${index}].id must be a non-empty string`);
          } else if (ruleIds.has(rule.id)) {
            fail(relative, `screen rule id is not unique: ${rule.id}`);
          } else {
            ruleIds.add(rule.id);
          }
          if (typeof rule.pattern !== "string" || rule.pattern === "") {
            fail(relative, `screen rule[${index}].pattern must be a non-empty string`);
          }
          if (!STATUSES.has(rule.status)) {
            fail(relative, `screen rule[${index}].status is invalid: ${rule.status}`);
          }
        }
      }
      if (manifest.signature != null && typeof manifest.signature !== "string") {
        fail(relative, "screen_manifest.signature must be a string when present");
      }
    }
  }

  if (descriptor.transcript != null) {
    const transcript = descriptor.transcript;
    if (!isPlainObject(transcript)) {
      fail(relative, "transcript must be null or an object");
    } else {
      if (typeof transcript.adapter_id !== "string" || transcript.adapter_id.trim() === "") {
        fail(relative, "transcript.adapter_id must be a non-empty string");
      }
      if (transcript.format !== "jsonl") {
        fail(relative, 'transcript.format must be "jsonl"');
      }
      if (!LOCATES.has(transcript.locate)) {
        fail(relative, "transcript.locate must be session_path or derived");
      }
    }
  }

  const capabilities = descriptor.capabilities;
  if (!isPlainObject(capabilities)) {
    fail(relative, "capabilities must be an object");
  } else {
    for (const key of [
      "can_prompt",
      "can_approve",
      "can_resume",
      "can_stream_transcript",
    ]) {
      if (typeof capabilities[key] !== "boolean") {
        fail(relative, `capabilities.${key} must be a boolean`);
      }
    }
    if (capabilities.can_resume === true && descriptor.resume == null) {
      fail(relative, "can_resume=true requires resume");
    }
    if (capabilities.can_stream_transcript === true && descriptor.transcript == null) {
      fail(relative, "can_stream_transcript=true requires transcript");
    }
  }
}

if (failures.length > 0) {
  console.error("[P16] descriptor validation failed:");
  for (const failure of failures) {
    console.error(`  - ${failure}`);
  }
  process.exit(1);
}

console.log(`[P16] descriptor validation passed (${FILES.length} files)`);
