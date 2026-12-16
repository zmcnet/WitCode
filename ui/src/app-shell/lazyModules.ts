import { lazyPane } from "@/app-shell/lazyPane.js";

/**
 * 与 @/settings/AutomationsSection.js 导出的 AUTOMATIONS_TOAST_ANCHOR_ID 保持一致。
 * 为取该常量不能静态导入整个自动化模块，否则会把自动化依赖链带回首屏入口。
 */
export const AUTOMATIONS_TOAST_ANCHOR_ID = "automations-main-toast-anchor";

/**
 * 首屏不需要、仅在用户打开对应视图/侧栏 tab 时才渲染的重型模块。
 * 统一在此声明按需加载组件（自带局部 Suspense），调用方保持原 JSX 即可。
 */
export const AutomationsSection = lazyPane(() =>
  import("@/settings/AutomationsSection.js").then((module) => ({
    default: module.AutomationsSection,
  })),
);

export const PluginStorePage = lazyPane(() =>
  import("@/settings/PluginStorePage.js").then((module) => ({
    default: module.PluginStorePage,
  })),
);

export const FileManagerPane = lazyPane(() =>
  import("@/WorkspaceFileTree.js").then((module) => ({
    default: module.FileManagerPane,
  })),
);

export const Terminal = lazyPane(() =>
  import("@/Terminal.js").then((module) => ({ default: module.Terminal })),
);

export const GitPane = lazyPane(() =>
  import("@/GitPane.js").then((module) => ({ default: module.GitPane })),
);

export const ModelTrajectoryPane = lazyPane(() =>
  import("@/ModelTrajectoryPane.js").then((module) => ({
    default: module.ModelTrajectoryPane,
  })),
);

export const DeveloperToolsPane = lazyPane(() =>
  import("@/DeveloperToolsPane.js").then((module) => ({
    default: module.DeveloperToolsPane,
  })),
);

export const TreemappingPane = lazyPane(() =>
  import("@/TreemappingPane.js").then((module) => ({
    default: module.TreemappingPane,
  })),
);

export const WhiteboardPane = lazyPane(() =>
  import("@/WhiteboardPane.js").then((module) => ({
    default: module.WhiteboardPane,
  })),
);

export const BackgroundBashOutputSidePane = lazyPane(() =>
  import("@/app-shell/BackgroundBashOutputSidePane.js").then((module) => ({
    default: module.BackgroundBashOutputSidePane,
  })),
);

export const SubagentDirectorySidePane = lazyPane(() =>
  import("@/app-shell/SubagentDirectorySidePane.js").then((module) => ({
    default: module.SubagentDirectorySidePane,
  })),
);

export const WorkflowRunSidePane = lazyPane(() =>
  import("@/app-shell/WorkflowRunSidePane.js").then((module) => ({
    default: module.WorkflowRunSidePane,
  })),
);

export const WorkflowRunDirectorySidePane = lazyPane(() =>
  import("@/app-shell/WorkflowRunDirectorySidePane.js").then((module) => ({
    default: module.WorkflowRunDirectorySidePane,
  })),
);

export const WorkflowActorSessionSidePane = lazyPane(() =>
  import("@/app-shell/WorkflowActorSessionSidePane.js").then((module) => ({
    default: module.WorkflowActorSessionSidePane,
  })),
);

export const WorkflowWorkspaceSidePane = lazyPane(() =>
  import("@/app-shell/WorkflowWorkspaceSidePane.js").then((module) => ({
    default: module.WorkflowWorkspaceSidePane,
  })),
);

export const WorkflowArtifactSidePane = lazyPane(() =>
  import("@/app-shell/WorkflowArtifactSidePane.js").then((module) => ({
    default: module.WorkflowArtifactSidePane,
  })),
);

export const SidePaneTerminalPane = lazyPane(() =>
  import("@/SidePaneTerminalPane.js").then((module) => ({
    default: module.SidePaneTerminalPane,
  })),
);
