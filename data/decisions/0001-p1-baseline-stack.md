# 0001 P1 工程基线技术选型

- 编号：0001
- 标题：P1 工程基线技术选型与仓库布局
- 日期：2026-12-06
- 状态：已接受
- 决策者：用户 + 主代理

## 背景

P1 需要可构建、可测试、可启动的空壳，并为 P2+ 的 Rust 核心与 Tauri 桌面壳打底。用户已确认前端暂定 React + Vite + TypeScript、平台 Windows 优先、Gitea 作为远程仓库。

## 选项

1. Tauri 2 + Rust workspace（crates/* 与 src-tauri 分离）+ React 19/Vite/TS + npm + just
2. Electron + Node 核心（体积大、权限模型弱，与 SPEC §3.1 冲突）
3. 纯 Web 优先（与“桌面优先、Web 是插件”的定位冲突）

## 决定

采用选项 1：

- 桌面壳：Tauri 2，`src-tauri/` 为独立 crate（根 workspace `exclude`，自身声明空 `[workspace]`），避免与核心 workspace 的构建节奏耦合。
- 核心：Cargo workspace `crates/{core,llm,tools,sandbox,plugin-api}`，edition 2021、`rust-version = 1.80`，stable 工具链由 `rust-toolchain.toml` 固定（含 rustfmt/clippy）。
- 前端：`ui/` 独立 npm 项目，React + Vite + TypeScript，开发端口固定 5173（strictPort），构建产物 `ui/dist`。
- 根 `package.json` 只承载 `@tauri-apps/cli` 与 Tauri 脚本，不承载前端依赖。
- 任务入口：`justfile`（`check / dev / accept`），CI 与本地验收共用同一组命令。
- 包管理器：npm（lockfile 入库），Windows 为主平台。

## 后果

- 正面：核心与壳解耦；P2 起可在不启动 GUI 的情况下跑 `cargo test`；前端可独立开发。
- 负面/代价：根目录与 `ui/` 各有一份 `package-lock.json`；`just` 需在本机安装。
- 后续需要关注：Linux CI 上 Tauri 依赖 GTK/WebKit，CI 首期用 windows-latest 全量检查。
- MSRV 分层：根 workspace 原为 `rust-version = 1.80`；P7 引入 sha2/digest/similar 后提升到 **1.88**（P7 记录），`src-tauri/` 独立 crate 仍按 Tauri 2.13 要求设 `rust-version = 1.92`。两者不同是有意为之，不是漏改。

## 参考

- SPEC §3.1、§3.2
- DEVELOPMENT-PLAN §3、§4、P1
