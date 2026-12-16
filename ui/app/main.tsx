import { createRoot } from "react-dom/client";
import { AppErrorBoundary, Root, ZCodeIntlProvider } from "@/index.js";
import "@/styles.css";
import { createPlaceholderPlatform } from "./placeholderPlatform.js";
import { createPlaceholderServices } from "./placeholderServices.js";

const container = document.getElementById("root");
if (!container) {
  throw new Error("WitCode UI baseline: #root element not found");
}

createRoot(container).render(
  <AppErrorBoundary>
    <ZCodeIntlProvider>
      <Root
        services={createPlaceholderServices()}
        platform={createPlaceholderPlatform()}
        restoreSession={false}
        allowOpenWorkspace={false}
        preferDirectoryBrowser
        supportsEmbeddedBrowser={false}
        allowRemoteWorkspace={false}
      />
    </ZCodeIntlProvider>
  </AppErrorBoundary>,
);
