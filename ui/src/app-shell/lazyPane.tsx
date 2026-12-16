import {
  lazy,
  Suspense,
  type ComponentProps,
  type ComponentType,
  type ReactNode,
} from "react";
import { PaneLoadingFallback } from "@/app-shell/PaneLoadingFallback.js";

/**
 * 把动态 import 的组件包装为自带局部 Suspense 的组件。
 * 调用方可以保持原有 JSX 不变；加载失败仍向上抛给外层错误边界。
 */
export function lazyPane<T extends ComponentType<any>>(
  loader: () => Promise<{ default: T }>,
  fallback: ReactNode = <PaneLoadingFallback />,
) {
  const LazyComponent = lazy(loader) as unknown as ComponentType<ComponentProps<T>>;
  return function LazyPaneBoundary(props: ComponentProps<T>) {
    return (
      <Suspense fallback={fallback}>
        <LazyComponent {...props} />
      </Suspense>
    );
  };
}
