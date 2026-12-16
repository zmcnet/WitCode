import { LoaderCircle } from "lucide-react";
import { useZCodeIntl } from "@/i18n/IntlProvider.js";
import { cn } from "@/components/lib/utils.js";

/** 懒加载面板的轻量占位，保持与 ZCode 现有加载图标一致的视觉语言。 */
export function PaneLoadingFallback({ className }: { className?: string }) {
  const { intl } = useZCodeIntl();
  const label = intl.formatMessage({ id: "common.loading" });
  return (
    <div
      role="status"
      aria-busy="true"
      aria-label={label}
      className={cn("flex h-full min-h-0 items-center justify-center bg-background", className)}
    >
      <LoaderCircle
        aria-hidden="true"
        className="size-5 animate-spin text-foreground-subtle motion-reduce:animate-none"
      />
    </div>
  );
}
