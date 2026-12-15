# WitCode

AI 编程 Agent 工作台：桌面优先（Tauri 2 + Rust 核心），三大正交能力——可替换引擎（Engine Profile）、伙伴辅助决策（Partner）、子代理执行（Sub-agent）。

## 文档入口

| 文档 | 内容 |
|---|---|
| [AGENTS.md](AGENTS.md) | 开发代理启动提示词与铁律 |
| [data/HANDOFF-DESKTOP-2026-12-15.md](data/HANDOFF-DESKTOP-2026-12-15.md) | **桌面端接手文档**：现状盘点、缺口、S1–S5 路线与任务书 |
| [data/SPEC-v2.md](data/SPEC-v2.md) | 架构与数据契约（唯一技术真源） |
| [data/DEVELOPMENT-PLAN.md](data/DEVELOPMENT-PLAN.md) | P1–P17 原始阶段计划；P18/P19/H1/H2 见 STATUS 与 decisions |
| [data/STATUS.md](data/STATUS.md) | 当前进度（阶段真源） |
| [data/HANDOVER-DEEP-DIVE.md](data/HANDOVER-DEEP-DIVE.md) | 接手剖析与开发边界说明 |
| [data/TECH-DEBT-REGISTER.md](data/TECH-DEBT-REGISTER.md) | 深度体检与债务登记 |
| [data/OPEN-QUESTIONS.md](data/OPEN-QUESTIONS.md) | 待决问题 |
| [data/decisions/](data/decisions/) | 架构决策记录 |
| [data/RESEARCH-INDEX.md](data/RESEARCH-INDEX.md) | 外部调研索引 |

## 仓库结构

```
crates/        # Rust 核心：core / engine / llm / tools / sandbox / plugin-api
src-tauri/     # Tauri 桌面壳、commands、ACL
ui/            # React + Vite + TypeScript 前端（桌面 index.html + 只读 web.html）
plugins/       # 第一方插件源码（每个插件一个目录）
test/          # 测试资产：fixture、演示场景、示例 Profile（不放插件）
data/          # 规格、计划、状态、决策、验收脚本、调研
tmp/           # 临时文件（不入库）
```

## 开发环境

- Windows 10/11（MVP 主平台），MSVC BuildTools + WebView2
- Rust stable（rustfmt、clippy）
- Node.js 20.19+ / 22.13+（Vite 8 要求）与 npm
- [just](https://github.com/casey/just)（任务入口）

## 快速开始

```bash
just check   # fmt + clippy + test + 前端 lint/typecheck/build + Tauri check
just dev     # 启动 Tauri 开发窗口
just accept  # 当前指向 P1 验收；最新门禁请运行 data/acceptance/P19/accept.ps1
```

## 状态

当前阶段见 [data/STATUS.md](data/STATUS.md)。
