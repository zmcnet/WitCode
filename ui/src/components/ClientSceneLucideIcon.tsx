import { useEffect, useState, type ReactNode } from "react";
import type { LucideIcon, LucideProps } from "lucide-react";
import type { IconName } from "lucide-react/dynamic.mjs";

type DynamicIconImports = typeof import("lucide-react/dynamic.mjs").dynamicIconImports;

interface ClientSceneLucideIconProps extends Omit<LucideProps, "children"> {
  fallback: ReactNode;
  name?: string;
}

/**
 * dynamicIconImports 汇总了全部 Lucide 图标的加载器（约 380KB），仅在真正需要解析
 * Client Scene 下发的图标名称时才按需加载；未知名称仍通过 map 的 key 校验回退。
 */
let dynamicIconImportsPromise: Promise<DynamicIconImports> | null = null;

function loadDynamicIconImports(): Promise<DynamicIconImports> {
  dynamicIconImportsPromise ??= import("lucide-react/dynamic.mjs").then(
    (module) => module.dynamicIconImports,
  );
  return dynamicIconImportsPromise;
}

/** 按 Client Scenes 下发的 Lucide canonical 名称加载图标，未知名称保留调用方语义回退。 */
export function ClientSceneLucideIcon({
  fallback,
  name,
  ...iconProps
}: ClientSceneLucideIconProps) {
  const normalizedName = name?.trim();
  const [resolved, setResolved] = useState<{
    Icon: LucideIcon;
    name: IconName;
  } | null>(null);

  useEffect(() => {
    let cancelled = false;
    if (!normalizedName) return undefined;

    void loadDynamicIconImports()
      .then((imports) => {
        if (cancelled || !Object.prototype.hasOwnProperty.call(imports, normalizedName)) {
          return undefined;
        }
        const loadIcon = imports[normalizedName as IconName];
        if (!loadIcon) return undefined;
        return loadIcon()
          .then((iconModule) => {
            if (!cancelled) {
              setResolved({
                Icon: iconModule.default as LucideIcon,
                name: normalizedName as IconName,
              });
            }
          })
          .catch(() => {
            if (!cancelled) setResolved(null);
          });
      })
      .catch(() => {
        if (!cancelled) setResolved(null);
      });

    return () => {
      cancelled = true;
    };
  }, [normalizedName]);

  if (!normalizedName || resolved?.name !== normalizedName) return fallback;

  const Icon = resolved.Icon;
  return <Icon {...iconProps} data-client-scene-lucide-icon={normalizedName} />;
}
