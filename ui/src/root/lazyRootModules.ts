import { lazyPane } from "@/app-shell/lazyPane.js";

/** 设置页仅在用户打开设置时渲染，按需加载其整条依赖链（自动化、MCP、拼音搜索等）。 */
export const SettingsPage = lazyPane(() =>
  import("@/SettingsPage.js").then((module) => ({ default: module.SettingsPage })),
);

/** 远程连接对话框仅在 allowRemoteWorkspace 且用户触发时渲染；加载期间不占用可见区域。 */
export const SSHDialog = lazyPane(
  () => import("@/SSHDialog.js").then((module) => ({ default: module.SSHDialog })),
  null,
);
