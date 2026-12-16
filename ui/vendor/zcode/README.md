# Vendored ZCode workspace packages

Source: ZCode v4.0.0, git commit `a4b4445141eb7d3b3e99eada9292775383bfc44e`
(`chore: sync ZCode source v4.0.0`), path `packages/{shared,services,rpc,provider,provider-node,design-runtime,session-control,zcode-cua,model-option-map}`.

License: Apache-2.0 (see `LICENSE` and `NOTICE.md` in this directory, copied verbatim from the ZCode repository root).

## Modifications relative to upstream

This directory is a build-support subset for the WitCode UI baseline:

- Only `src/` (or the prebuilt `.js`/`.d.ts` files for `zcode-cua`) is copied. Tests, test
  fixtures, `tsconfig*.json`, vitest configs and contract example files were removed.
- `package.json` files were slimmed to `name`, `version`, `private`, `type`, `imports`,
  `exports` (plus `dependencies` for browser-safe packages). Upstream `scripts` and
  `devDependencies` were dropped.
- Node-only / native heavy dependencies were stripped:
  - `@zcode/shared`: removed `@napi-rs/keyring` (only dynamically imported by the node-only
    `credential-security/systemCredentialCipher.ts`).
  - `@zcode/services`: removed `node-pty`, `@larksuiteoapi/node-sdk`,
    `@agentclientprotocol/sdk`, `chokidar`, `node-forge`, `undici`, `yauzl`, `yazl`
    (node-only host paths). Pure-JS helpers used by browser-safe services (`croner`, `ignore`,
    `smol-toml`, `yaml`, `zod`) are kept.
  - `@zcode/zcode-cua`: removed `@modelcontextprotocol/sdk` (its shipped JS does not import it).
- No source files were modified. Tests and `contract.example.ts` / `contract.test.ts` files
  under the vendored `vendor/zcode/*/src/` were removed. The only edited ZCode file in `ui/`
  is `ui/src/styles.css` (Tailwind `@source` path for `streamdown` fixed to the new
  `ui/node_modules` location).
- `ui/patches/` keeps upstream ZCode patches for `@aiden0z/pptx-renderer@1.2.4` and
  `@extend-ai/react-xlsx@0.16.0` (applied via `pnpm-workspace.yaml` `patchedDependencies`).
  `ui/package.json` pins the few dependencies whose newer semver releases broke ZCode's
  source types (`@pierre/diffs@1.1.22`, `@extend-ai/react-xlsx@0.16.0`,
  `@extend-ai/react-docx@0.8.1`, `typescript@6.0.2`, `react`/`react-dom@19.2.7`).
