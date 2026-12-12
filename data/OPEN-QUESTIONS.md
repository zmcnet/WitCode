# WitCode 开放问题

> 非阻塞问题记录在此，继续推进；阶段结束或遇到阻塞时统一问用户。
> 格式：- [ ] 问题 / 背景 / 需要谁决定 / 影响范围

- [x] 前端框架最终选型——用户已确认 React + Vite + TypeScript（2026-12-06）。
- [x] MVP 主开发平台——用户已确认 Windows 优先（2026-12-06）。
- [x] Gitea 远程地址与推送时机——已提供 `http://jy.jiuyuecat.top:30000/jiuyuecat/WitCode.git`，每阶段提交后推送（2026-12-06）。
- [ ] Gitea Actions runner 是否可用（`.gitea/workflows/ci.yml` 已提供但可能无 runner）——需用户确认；不影响本地 `just check`。
- [ ] 应用标识 `com.witcode.desktop` 与产品名 WitCode 是否最终采用——非阻塞，影响安装包身份，P1 后仍可改。
- [ ] P2 事件封套与存储双轨（事件文件真源 + jsonl 镜像 + SQLite 索引）按 `data/decisions/0002-p2-event-log-contract.md` 执行——请用户复核；P2 验收前可调整，不阻塞实施。
