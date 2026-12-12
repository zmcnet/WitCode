# WitCode 调研索引（data/research/*.md → SPEC-v2 映射）

调研日期：2026-12-06。所有源码调研均为只读，未执行下载代码。
规格书见 [SPEC-v2.md](SPEC-v2.md)。

## 一、按来源

| 笔记 | 对象 | 关键结论（一句话） | 主要影响章节 |
|---|---|---|---|
| dsh.md | DeepSeek Harness（万物皆插件） | 无特权核心 + 执行流水线固定；审批闭集 fail-closed、策略入日志可回放；无签名信任分层 | §3.2/3.3/3.4/6/7 |
| zcode.md | ZCode 开源仓库（zai-org/ZCode） | 双层清单 + 能力表网关 + 授权档位链；`always_ask` 结构化；权限收紧硬不变量 | §3.1/3.3/5/6/8 |
| codex.md | OpenAI Codex CLI | 审批沉淀为规则；权限说明由 approval×sandbox 矩阵生成；无轮次上限 + auto-compact | §5.1/5.2/6/10/12 |
| claude-code.md | Claude Code / Agent SDK | 审批六步固定顺序（hook→deny→ask→mode→allow→answerer）；子代理报告注入扫描；cache-safe 压缩 | §5/6/8/10 |
| protocols.md | MCP 2026-07-28 / A2A 1.0 / ACP v2 / AG-UI 1.0 | MCP 三层拆分与命名空间；消息/产物分离；投影 snapshot/delta 原子语义 | §2/3.3/6/8.3/9 |
| cursor-kiro-amp.md | Cursor / Kiro / Amp 公开文档 | 规则四类激活；capability×scope×deny-overrides；spec 三阶段门禁；checkpoint/fork 分离 | §3.5/5/6/8.4/9 |
| opencode-crush.md | OpenCode / Crush 源码 | transform+hook+Scope 回卷；claim + 孤儿结算；AST 级命令分类；编辑分层匹配 | §3.3/5.2/6/9/12 |
| gemini-cli.md | Gemini CLI 源码 | Policy Engine 分层 tier + 首条命中；扩展策略只能收紧；压缩阈值与工具输出掩码 | §3.3/6/10/12 |
| goose-continue.md | Goose / Continue 源码 | Recipes 参数模板；四档审批 UX；全局"记住"跨项目污染的反面案例 | §5.4/6/8 |
| cline.md | Cline 源码 | 审批 live-guard + 拒绝不计 mistake limit；Plan/Act 重建 session；run 级 checkpoint + HEAD CAS；投影式压缩 | §5/6/8/9/10 |
| roo.md | Roo Code 源码 | Custom Modes + fileRegex；Boomerang 完成回传绑定调用 id；无深度/并发保护 | §5/6/8.2/9 |
| openhands.md | OpenHands / software-agent-sdk | 一事件一文件 + 序号游标；View 重建强制配对；委派共享 workspace 但确认回调缺省即批准（反例） | §7/8/9 |
| aider-swe.md | Aider / SWE-agent | ToolDeclaration 应是完整 ACI 包；格式与提示同包；exit_status 与 submission 分离 | §3.2/5.1/5.2/6/9/10 |
| multiagent-coord.md | CrewAI / AutoGen / LangGraph / MetaGPT | 顾问型 Agent 无先例；TerminationPolicy 条件树；资源租约 + VersionStamp；checkpoint 表结构 | §5.1/8.3/8.4/9/11/13 |
| tauri-sandbox.md | Tauri 2 + Windows 沙箱 | Tauri ACL 是粗门禁（command 必须登记）；Windows 受限令牌无读/网络隔离，须 fail-closed | §3.1/7/15 |
| context-cost.md | Manus / Anthropic / OpenAI / LangChain / LiteLLM | KV-cache 一等约束；clear_at_least 值得性检查；结构化摘要 schema；预算预留-结算 | §10/11 |
| alma.md | Alma（闭源 GUI）+ herdr（Apache-2.0 Rust 运行时） | 记忆全局可读可忘但弱审计；注意力排序/去抖/静音；四层 agent 适配（进程/屏幕/hook/OSC）；只存 session ref 不读 transcript | §3.1/3.3/6/9/10 |

## 二、按规格书章节反查

| 章节 | 主要来源 |
|---|---|
| §3.1 客户端/权限两层 | ZCode、Tauri、Alma（收件箱 UI） |
| §3.2 流水线/事件总线 | dsh、ZCode、Aider-SWE（观察契约） |
| §3.3 插件系统 | dsh、ZCode、Gemini、OpenCode、Alma/herdr（agent_runtime 适配层） |
| §3.4 信任模型 | dsh、ZCode、Gemini |
| §3.5 Web/投影 | 协议族、Cursor/Kiro/Amp |
| §5 Profile/规则/Loop | ZCode、Codex、Kiro、Claude Code、Goose、Aider-SWE |
| §6 审批 | dsh、ZCode、Codex、Claude Code、Kiro、Gemini、Continue、OpenHands、Alma/herdr（注意力收件箱） |
| §7 沙箱 | dsh、Codex、Tauri、OpenHands |
| §8 子代理 | ZCode、Claude Code、Roo、OpenHands、OpenCode、多智能体 |
| §9 日志/恢复 | OpenHands、LangGraph、ZCode、Cursor/Kiro、OpenCode |
| §10 上下文 | Manus/Anthropic、Codex、Claude Code、Gemini、OpenCode、Alma（长期记忆） |
| §11 成本 | Manus、LiteLLM、AG-UI usage、多智能体预算 |
| §12 模型路由 | Codex、OpenCode/Crush、Aider-SWE |
| §13 伙伴 | 多智能体（请求侧契约）、Claude Code（advisor 策略段） |

## 三、采纳/不采纳速记

**采纳**：dsh 闭集审批 + 流水线；ZCode 能力表 + 权限收紧；Codex 审批沉淀 + 权限矩阵；Claude Code 六步顺序 + 注入扫描；Kiro deny-overrides + 父子权限；LangGraph 资源租约/checkpoint；Manus KV-cache 纪律；Anthropic clear_at_least；LiteLLM 预留-结算。

**明确不采纳**：Crush 插件即可执行脚本；Amp 默认不询问 + MCP 无匹配即允许；Kiro/Claude hooks 在权限路径 fail-open；ACP 被审批方定义 allow_always；Kiro checkpoint 删除上下文；Continue 子代理免审批；OpenHands 确认回调缺省批准；Roo 无深度保护。

## 四、笔记使用说明

- 各笔记含源码 commit（如 ZCode `8ba1fdb`、OpenCode `70d9ee5f`），结论随版本可能漂移。
- 笔记中的外部链接为调研时点快照，访问前先确认仍有效。
- SPEC-v2 以“机制与契约”为准，不复述笔记里的实现细节；需要落地时先读对应笔记。
