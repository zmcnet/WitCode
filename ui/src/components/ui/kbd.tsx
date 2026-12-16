import * as React from "react";
import { cn } from "../lib/utils";

/** 判断是否为 Apple 键盘平台（复制自 ZCode lib/keyboardShortcuts，仅保留所需逻辑）。 */
function isAppleKeyboardPlatform(): boolean {
  if (typeof navigator === "undefined") return false;
  const platform = navigator.platform?.toLowerCase() ?? "";
  const userAgent = navigator.userAgent ?? "";
  if (
    platform.includes("mac") ||
    platform.includes("iphone") ||
    platform.includes("ipad") ||
    platform.includes("ipod")
  ) {
    return true;
  }
  return /Mac|iPhone|iPad|iPod/.test(userAgent);
}

/** 键帽徽标（复制自 ZCode ControlShortcutBadge，去掉业务 util 依赖）。 */
function ControlShortcutBadge({ className, style, ...props }: React.ComponentProps<"kbd">) {
  const apple = isAppleKeyboardPlatform();
  return (
    <kbd
      data-slot="kbd"
      className={cn(
        "rounded-md h-4 inline-flex shrink-0 items-center bg-tooltip-tag px-1.5 text-ui-xs font-medium text-tooltip-tag-foreground",
        apple ? "tracking-normal" : "font-mono",
        className,
      )}
      style={{
        ...(apple
          ? {
              fontFamily:
                '-apple-system, BlinkMacSystemFont, "SF Pro Text", "SF Pro Display", "Helvetica Neue", sans-serif',
            }
          : {}),
        ...style,
      }}
      {...props}
    />
  );
}

/** 每个按键保留独立键帽，复用全应用快捷键提示的样式与平台字体。 */
function Kbd({ className, ...props }: React.ComponentProps<"kbd">) {
  return (
    <ControlShortcutBadge
      // 原因：旧键帽使用未定义的 muted 色彩 token，实际渲染透明；统一复用共享快捷键徽标。
      className={cn("pointer-events-none min-w-4 select-none justify-center gap-1", className)}
      {...props}
    />
  );
}

/** 键帽组合容器：把一次组合的多个键横排（gap-1），如 ⌘ + K。 */
function KbdGroup({ className, ...props }: React.ComponentProps<"div">) {
  return (
    <div
      data-slot="kbd-group"
      className={cn("inline-flex items-center gap-1", className)}
      {...props}
    />
  );
}

export { Kbd, KbdGroup };
