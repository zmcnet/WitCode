/**
 * External runtime transport (decision 0018 §4–§5).
 *
 * The Tauri command names below follow the P16 contract. List endpoints try a
 * couple of aliases because B is landing in parallel; side-effecting commands
 * use exactly one name and never retry implicitly. In plain `vite dev` the
 * in-memory mock keeps the tab demonstrable without a host.
 */
import { invoke } from '@tauri-apps/api/core'
import { formatError } from '../lib/transport'
import { hasTauriRuntime } from '../lib/tauri'
import {
  normalizeDescriptorEntries,
  normalizeLaunchResult,
  normalizeResumeResult,
  normalizeRuntimeOutput,
  normalizeRuntimeSendResult,
  normalizeRuntimeSessions,
  normalizeRuntimeState,
  type RuntimeDescriptorEntry,
  type RuntimeLaunchResult,
  type RuntimeOutputPage,
  type RuntimeResumeResult,
  type RuntimeSendResult,
  type RuntimeSessionView,
  type RuntimeStateView,
  type RuntimeStatus,
  type RuntimeTranscriptLine,
} from './types'

/** Command names are frozen here so the host wiring has a single source. */
export const RUNTIME_COMMANDS = {
  descriptors: 'runtime_descriptors',
  sessions: 'runtime_sessions',
  launch: 'runtime_launch',
  state: 'runtime_state',
  output: 'runtime_output',
  sendText: 'runtime_send_text',
  pin: 'runtime_pin',
  resume: 'runtime_resume',
  close: 'runtime_close',
} as const

const DESCRIPTOR_COMMAND_ALIASES = [
  RUNTIME_COMMANDS.descriptors,
  'runtime_list_descriptors',
] as const

const SESSION_COMMAND_ALIASES = [
  RUNTIME_COMMANDS.sessions,
  'runtime_pane_list',
  'runtime_list_sessions',
] as const

const PIN_COMMAND_ALIASES = [
  RUNTIME_COMMANDS.pin,
  'runtime_set_pinned',
] as const

const RESUME_COMMAND_ALIASES = [
  RUNTIME_COMMANDS.resume,
  'runtime_resume_session',
] as const

export interface RuntimeLaunchInput {
  descriptorId: string
  /** Empty when the user has no workspace; the host resolves cwd. */
  workspace: string | null
  paneId: string
}

export interface RuntimeApi {
  readonly mode: 'tauri' | 'mock'
  descriptors: () => Promise<RuntimeDescriptorEntry[]>
  sessions: () => Promise<RuntimeSessionView[]>
  launch: (input: RuntimeLaunchInput) => Promise<RuntimeLaunchResult>
  state: (runtimeId: string) => Promise<RuntimeStateView>
  output: (runtimeId: string, sinceSeq: number) => Promise<RuntimeOutputPage>
  sendText: (runtimeId: string, text: string) => Promise<RuntimeSendResult>
  setPinned: (runtimeId: string, pinned: boolean) => Promise<void>
  resume: (runtimeId: string) => Promise<RuntimeResumeResult>
  close: (runtimeId: string, forget: boolean) => Promise<void>
}

function isMissingCommand(error: unknown): boolean {
  const message = formatError(error).toLowerCase()
  if (message.includes('unknown command') || message.includes('not implemented')) {
    return true
  }
  if (message.includes('command') && message.includes('not found')) return true
  return (
    message.includes('未找到命令') ||
    message.includes('命令不存在') ||
    message.includes('未实现')
  )
}

async function invokeFirst(
  names: readonly string[],
  args?: Record<string, unknown>,
): Promise<unknown> {
  let lastError: unknown = null
  for (let index = 0; index < names.length; index += 1) {
    const name = names[index]
    if (name === undefined) continue
    try {
      return args === undefined
        ? await invoke<unknown>(name)
        : await invoke<unknown>(name, args)
    } catch (error: unknown) {
      lastError = error
      const last = index === names.length - 1
      if (last || !isMissingCommand(error)) throw error
    }
  }
  throw lastError
}

function createTauriRuntimeApi(): RuntimeApi {
  return {
    mode: 'tauri',

    descriptors: async () =>
      normalizeDescriptorEntries(await invokeFirst(DESCRIPTOR_COMMAND_ALIASES)),

    sessions: async () =>
      normalizeRuntimeSessions(await invokeFirst(SESSION_COMMAND_ALIASES)),

    launch: async (input) => {
      const result = normalizeLaunchResult(
        await invoke<unknown>(RUNTIME_COMMANDS.launch, {
          descriptorId: input.descriptorId,
          workspace: input.workspace ?? '',
          paneId: input.paneId,
        }),
      )
      if (result === null) {
        throw new Error('宿主未返回运行时 ID（runtime_launch）。')
      }
      return result
    },

    state: async (runtimeId) =>
      normalizeRuntimeState(
        await invoke<unknown>(RUNTIME_COMMANDS.state, { runtimeId }),
      ),

    output: async (runtimeId, sinceSeq) =>
      normalizeRuntimeOutput(
        await invoke<unknown>(RUNTIME_COMMANDS.output, {
          runtimeId,
          sinceSeq,
        }),
        sinceSeq,
      ),

    sendText: async (runtimeId, text) =>
      normalizeRuntimeSendResult(
        await invoke<unknown>(RUNTIME_COMMANDS.sendText, {
          runtimeId,
          text,
        }),
      ),

    setPinned: async (runtimeId, pinned) => {
      await invokeFirst(PIN_COMMAND_ALIASES, { runtimeId, pinned })
    },

    resume: async (runtimeId) => {
      const result = normalizeResumeResult(
        await invokeFirst(RESUME_COMMAND_ALIASES, { runtimeId }),
      )
      if (result === null) {
        throw new Error('宿主未返回恢复结果（runtime_resume）。')
      }
      return result
    },

    close: async (runtimeId, forget) => {
      // `forget` removes the persisted pane; the UI close button is explicit
      // and should not resurrect the card on the next `runtime_sessions`.
      await invoke<void>(RUNTIME_COMMANDS.close, { runtimeId, forget })
    },
  }
}

// ---------------------------------------------------------------------------
// Mock store (vite dev and tests without an injected adapter)
// ---------------------------------------------------------------------------

interface MockRuntime {
  runtimeId: string
  paneId: string
  descriptorId: string
  displayName: string
  pinned: boolean
  running: boolean
  startedAt: string
  lines: RuntimeTranscriptLine[]
  nextSeq: number
}

const MOCK_DESCRIPTORS: readonly RuntimeDescriptorEntry[] = [
  {
    id: 'claude-code',
    displayName: 'Claude Code',
    tags: ['agent', 'cli', 'claude'],
    processNames: ['claude', 'claude.exe'],
    envHint: 'CLAUDE_CODE_ENTRYPOINT',
    detected: true,
    detectReason: 'mock：检测到 claude 进程名',
    stateSources: ['hook', 'osc', 'screen', 'process'],
    capabilities: {
      canPrompt: true,
      canApprove: false,
      canResume: true,
      canStreamTranscript: true,
    },
    hasResume: true,
    hasTranscript: true,
  },
  {
    id: 'codex',
    displayName: 'Codex CLI',
    tags: ['agent', 'cli', 'openai'],
    processNames: ['codex', 'codex.exe'],
    envHint: 'CODEX_SESSION_ID',
    detected: false,
    detectReason: 'mock：未发现 codex 进程（仍可手动启动）',
    stateSources: ['osc', 'screen', 'process'],
    capabilities: {
      canPrompt: true,
      canApprove: false,
      canResume: true,
      canStreamTranscript: true,
    },
    hasResume: true,
    hasTranscript: true,
  },
  {
    id: 'generic',
    displayName: '通用 PTY',
    tags: ['pty', 'generic'],
    processNames: [],
    envHint: null,
    detected: true,
    detectReason: 'mock：通用描述符始终可用',
    stateSources: ['screen', 'process'],
    capabilities: {
      canPrompt: true,
      canApprove: false,
      canResume: false,
      canStreamTranscript: true,
    },
    hasResume: false,
    hasTranscript: true,
  },
]

function createMockRuntimeApi(): RuntimeApi {
  const runtimes = new Map<string, MockRuntime>()
  let sequence = 0

  const stateOf = (runtime: MockRuntime): RuntimeStateView => {
    const status: RuntimeStatus =
      runtime.nextSeq <= 2 ? 'idle' : runtime.nextSeq <= 5 ? 'working' : 'idle'
    return {
      status,
      source: 'hook',
      ruleId: status === 'idle' ? 'session-ready' : 'streaming',
      evidence:
        status === 'idle'
          ? '提示符已返回'
          : `已收到 ${runtime.nextSeq} 行输出`,
      fallback: false,
      explain:
        status === 'idle'
          ? 'hook · session-ready · 提示符已返回。'
          : `hook · streaming · 已收到 ${runtime.nextSeq} 行输出。`,
      running: runtime.running,
      exited: !runtime.running,
      pinned: runtime.pinned,
      resumeUnavailable: false,
    }
  }

  const appendLine = (
    runtime: MockRuntime,
    text: string,
    stream: RuntimeTranscriptLine['stream'] = 'stdout',
  ) => {
    runtime.nextSeq += 1
    runtime.lines.push({
      seq: runtime.nextSeq,
      text,
      stream,
      at: new Date().toISOString(),
    })
  }

  const find = (runtimeId: string): MockRuntime => {
    const runtime = runtimes.get(runtimeId)
    if (runtime === undefined) {
      throw new Error(`运行时 ${runtimeId} 不存在或已关闭。`)
    }
    return runtime
  }

  const sessionOf = (runtime: MockRuntime): RuntimeSessionView => {
    const state = stateOf(runtime)
    return {
      runtimeId: runtime.runtimeId,
      paneId: runtime.paneId,
      descriptorId: runtime.descriptorId,
      displayName: runtime.displayName,
      status: state.status,
      source: state.source,
      ruleId: state.ruleId,
      evidence: state.evidence,
      fallback: state.fallback,
      explain: state.explain,
      pinned: runtime.pinned,
      running: runtime.running,
      resumeAvailable: !runtime.running,
      resumeUnavailable: false,
      resumeReason: null,
      cwd: null,
      startedAt: runtime.startedAt,
      pid: null,
    }
  }

  return {
    mode: 'mock',

    descriptors: async () => MOCK_DESCRIPTORS.map((entry) => ({ ...entry })),

    sessions: async () =>
      [...runtimes.values()]
        .filter((runtime) => runtime.running)
        .map(sessionOf),

    launch: async (input) => {
      const descriptor = MOCK_DESCRIPTORS.find(
        (entry) => entry.id === input.descriptorId,
      )
      if (descriptor === undefined) {
        throw new Error(`未知运行时描述符：${input.descriptorId}`)
      }
      sequence += 1
      const runtime: MockRuntime = {
        runtimeId: `mock-runtime-${sequence}`,
        paneId: input.paneId,
        descriptorId: descriptor.id,
        displayName: descriptor.displayName,
        pinned: false,
        running: true,
        startedAt: new Date().toISOString(),
        lines: [],
        nextSeq: 0,
      }
      appendLine(runtime, `[mock] 已启动 ${descriptor.displayName}（只读聊天）`, 'system')
      appendLine(runtime, '[mock] 外部 agent 的输出会追加到这里。')
      runtimes.set(runtime.runtimeId, runtime)
      return {
        runtimeId: runtime.runtimeId,
        paneId: runtime.paneId,
        pid: 4242 + sequence,
      }
    },

    state: async (runtimeId) => stateOf(find(runtimeId)),

    output: async (runtimeId, sinceSeq) => {
      const runtime = find(runtimeId)
      if (runtime.nextSeq < 8) {
        appendLine(runtime, `[mock] 增量输出 #${runtime.nextSeq + 1}`)
      }
      return {
        lines: runtime.lines.filter((line) => line.seq > sinceSeq),
        nextSeq: runtime.nextSeq,
      }
    },

    sendText: async (runtimeId, text) => {
      find(runtimeId)
      return {
        outcome: 'rejected',
        reason:
          text.trim().length === 0
            ? '文本为空。'
            : 'mock 模式不写入 stdin；真实宿主需要完成 shell 审批。',
      }
    },

    setPinned: async (runtimeId, pinned) => {
      find(runtimeId).pinned = pinned
    },

    resume: async (runtimeId) => {
      const existing = runtimes.get(runtimeId)
      if (existing === undefined) {
        throw new Error(`没有可恢复的运行时：${runtimeId}`)
      }
      existing.running = true
      return {
        runtimeId: existing.runtimeId,
        paneId: existing.paneId,
        status: 'resumed' as const,
        reason: null,
        pid: null,
      }
    },

    close: async (runtimeId) => {
      runtimes.delete(runtimeId)
    },
  }
}

export function createRuntimeApi(): RuntimeApi {
  return hasTauriRuntime() ? createTauriRuntimeApi() : createMockRuntimeApi()
}

/** Normalizes host failures for runtime cards. */
export function runtimeErrorMessage(error: unknown): string {
  return formatError(error)
}
