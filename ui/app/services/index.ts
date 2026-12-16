import type { IServiceAccessor } from "@zcode/services";
import { createWitCodeAgentService } from "../agent/index.js";
import {
  createWitCodeAccessor,
  type CreateWitCodeAccessorOptions,
} from "./accessor.js";

export interface CreateWitCodeServicesOptions
  extends Omit<CreateWitCodeAccessorOptions, "createAgentService"> {
  createAgentService?: CreateWitCodeAccessorOptions["createAgentService"];
}

let singleton: {
  accessor: ReturnType<typeof createWitCodeAccessor>;
  workspacePath: string;
} | null = null;

/**
 * 创建真实 IServiceAccessor。默认通过 D2 的 `createWitCodeAgentService` 接入
 * WitCode v4 会话/流式聊天服务；重复调用返回同一个稳定单例（UI 用 WeakMap 缓存服务）。
 */
export function createWitCodeServices(
  options: CreateWitCodeServicesOptions = {},
): IServiceAccessor {
  if (singleton) return singleton.accessor.services;
  const workspacePath = (options.workspacePath ?? "").trim();
  const accessor = createWitCodeAccessor({
    ...options,
    workspacePath,
    createAgentService:
      options.createAgentService ??
      ((agentOptions) =>
        createWitCodeAgentService({
          workspacePath: agentOptions.workspacePath || workspacePath,
        })),
  });
  singleton = { accessor, workspacePath };
  return accessor.services;
}

export function getWitCodeServices(workspacePath?: string): IServiceAccessor {
  return createWitCodeServices({ workspacePath });
}

/** 仅测试使用：释放单例与事件订阅，避免不同用例共享状态。 */
export function resetWitCodeServicesForTests(): void {
  singleton?.accessor.dispose();
  singleton = null;
}
