import { afterEach, describe, expect, it } from "vitest";
import type { IServiceAccessor } from "@zcode/services";
import type { InvokeFn } from "./shared/tauri.js";
import {
  createWitCodeServices,
  getWitCodeServices,
  resetWitCodeServicesForTests,
} from "./services/index.js";

const failingInvoke: InvokeFn = async (command) => {
  throw new Error(`测试中不应调用后端命令：${command}`);
};

afterEach(() => {
  resetWitCodeServicesForTests();
});

describe("createWitCodeServices singleton", () => {
  it("wires D2 createWitCodeAgentService by default and keeps a stable instance", () => {
    const services = createWitCodeServices({
      workspacePath: "/ws/default",
      invoke: failingInvoke,
      storage: null,
      windowTarget: null,
      autoRefresh: false,
    });
    expect(getWitCodeServices()).toBe(services);
    expect(getWitCodeServices("/ignored")).toBe(services);
    // D2 的工厂确实被调用：返回的服务对象具备 zcodeAgentService 接口方法。
    const agent = services.zcodeAgentService as unknown as Record<string, unknown>;
    expect(typeof agent.initialize).toBe("function");
    expect(typeof agent.disposeAll).toBe("function");
  });

  it("passes the trimmed workspace path to an injected agent factory once and resets cleanly", () => {
    const created: Array<{ workspacePath: string }> = [];
    const fakeAgent = {
      initialize: async () => ({ available: true }),
    } as unknown as IServiceAccessor["zcodeAgentService"];

    const first = createWitCodeServices({
      workspacePath: "  /ws/custom  ",
      invoke: failingInvoke,
      storage: null,
      windowTarget: null,
      autoRefresh: false,
      createAgentService: (options) => {
        created.push(options);
        return fakeAgent;
      },
    });
    expect(created).toEqual([{ workspacePath: "/ws/custom" }]);
    expect(first.zcodeAgentService).toBe(fakeAgent);
    expect(getWitCodeServices("/ignored")).toBe(first);
    expect(created).toHaveLength(1);

    resetWitCodeServicesForTests();
    const second = createWitCodeServices({
      workspacePath: "/ws/second",
      invoke: failingInvoke,
      storage: null,
      windowTarget: null,
      autoRefresh: false,
      createAgentService: (options) => {
        created.push(options);
        return fakeAgent;
      },
    });
    expect(second).not.toBe(first);
    expect(created).toEqual([
      { workspacePath: "/ws/custom" },
      { workspacePath: "/ws/second" },
    ]);
  });
});
