import { createRoot } from "react-dom/client";
import { AppErrorBoundary } from "@/ErrorBoundary.js";
import { ZCodeIntlProvider } from "@/i18n/IntlProvider.js";
import { Root } from "@/Root.js";
import "@/styles.css";
import { createWitCodePlatform } from "./platform.js";
import { getWitCodeServices } from "./services/index.js";
import { createTauriInvoke } from "./shared/tauri.js";
import { resolveInitialWorkspacePath } from "./services/workspace.js";

function renderFatalError(container: HTMLElement, error: unknown): void {
  const message = error instanceof Error ? error.message : String(error);
  container.textContent = `WitCode 启动失败：${message}`;
  container.setAttribute("role", "alert");
  container.style.padding = "24px";
  container.style.fontFamily = "system-ui, sans-serif";
}

async function bootstrap(): Promise<void> {
  const container = document.getElementById("root");
  if (!container) {
    throw new Error("WitCode UI: #root element not found");
  }

  const invoke = createTauriInvoke();
  // 以 zcode_workspace_ensure 为权威初始工作区（失败时仅在 settings.workspace_root
  // 通过目录校验后回退），避免旧无效路径卡住启动。
  const initialWorkspacePath = await resolveInitialWorkspacePath(invoke);

  const services = getWitCodeServices(initialWorkspacePath ?? "");
  const platform = createWitCodePlatform();
  const navPlatform =
    typeof navigator !== "undefined"
      ? `${navigator.platform ?? ""} ${navigator.userAgent ?? ""}`
      : "";
  const isWindowsDesktop = /win/i.test(navPlatform);

  createRoot(container).render(
    <AppErrorBoundary>
      <ZCodeIntlProvider
        settingService={services.settingService}
        broadcastService={services.broadcastService}
      >
        <Root
          services={services}
          platform={platform}
          {...(initialWorkspacePath
            ? {
                initialWorkspaceAbsPath: initialWorkspacePath,
                initialWorkspacePurpose: "project" as const,
              }
            : { initialWorkspacePurpose: "project" as const })}
          allowOpenWorkspace
          preferDirectoryBrowser
          supportsEmbeddedBrowser={false}
          allowRemoteWorkspace={false}
          isDesktop
          isWindowsDesktop={isWindowsDesktop}
        />
      </ZCodeIntlProvider>
    </AppErrorBoundary>,
  );
}

const rootContainer = document.getElementById("root");
void bootstrap().catch((error) => {
  console.error("[witcode] 桌面 UI 启动失败：", error);
  if (rootContainer) {
    renderFatalError(rootContainer, error);
  }
});
