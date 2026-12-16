import { cn } from "../lib/utils";
import { LoaderCircle } from "lucide-react";

// WitCode 复制版：去掉 ZCode 的 i18n 运行时依赖，默认 aria-label 为中文；调用方可透传覆盖。
function Spinner({ className, ...props }: React.ComponentProps<"svg">) {
  return (
    <LoaderCircle
      role="status"
      aria-label="加载中"
      className={cn("size-4 animate-spin", className)}
      {...props}
    />
  );
}

export { Spinner };
