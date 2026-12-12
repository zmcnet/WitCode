/**
 * Memory transport (decision 0016 §3).
 *
 * Commands are declared here (not in lib/hostCommands, which is frozen for
 * P14). Views are normalized by `./types`; the Tauri adapter only forwards
 * camelCase arguments that Tauri maps onto the Rust snake_case parameters.
 */
import { invoke } from '@tauri-apps/api/core'
import { formatError } from '../lib/transport'
import { hasTauriRuntime } from '../lib/tauri'
import {
  normalizeMemoryCandidates,
  normalizeMemoryRecord,
  normalizeMemoryRecords,
  normalizeRecalledMemories,
  type MemoryCandidateView,
  type MemoryDraft,
  type MemoryFilter,
  type MemoryRecordView,
  type MemoryScope,
  type MemoryStatus,
  type MemoryWriteInput,
  type RecalledMemoryView,
} from './types'

export interface MemoryApi {
  readonly mode: 'tauri' | 'mock'
  list: (filter?: MemoryFilter) => Promise<MemoryRecordView[]>
  candidates: (sessionId: string | null) => Promise<MemoryCandidateView[]>
  add: (input: MemoryWriteInput) => Promise<MemoryRecordView | null>
  confirm: (candidateId: string) => Promise<MemoryRecordView | null>
  reject: (candidateId: string) => Promise<void>
  forget: (id: string) => Promise<void>
  forgetScope: (scope: MemoryScope, scopeKey: string | null) => Promise<number>
  recall: (query: string, topK: number) => Promise<RecalledMemoryView[]>
  setIncognito: (sessionId: string, enabled: boolean) => Promise<void>
}

function createTauriMemoryApi(): MemoryApi {
  return {
    mode: 'tauri',

    list: async (filter) =>
      normalizeMemoryRecords(
        await invoke<unknown>('memory_list', { filter: filter ?? {} }),
      ),

    candidates: async (sessionId) => {
      if (sessionId === null || sessionId.length === 0) return []
      return normalizeMemoryCandidates(
        await invoke<unknown>('memory_candidates', { sessionId }),
      )
    },

    add: async (input) =>
      normalizeMemoryRecord(
        await invoke<unknown>('memory_add', { record: input }),
      ),

    confirm: async (candidateId) =>
      normalizeMemoryRecord(
        await invoke<unknown>('memory_confirm', { candidateId }),
      ),

    reject: async (candidateId) => {
      await invoke<void>('memory_reject', { candidateId })
    },

    forget: async (id) => {
      await invoke<void>('memory_forget', { id })
    },

    forgetScope: async (scope, scopeKey) => {
      // The Rust command takes `String` and treats "" as "whole scope".
      const count = await invoke<unknown>('memory_forget_scope', {
        scope,
        scopeKey: scopeKey ?? '',
      })
      return typeof count === 'number' && Number.isFinite(count)
        ? Math.max(0, Math.trunc(count))
        : 0
    },

    recall: async (query, topK) =>
      normalizeRecalledMemories(
        await invoke<unknown>('memory_recall', { query, topK }),
      ),

    setIncognito: async (sessionId, enabled) => {
      await invoke<void>('memory_set_incognito', { sessionId, enabled })
    },
  }
}

function seedRecords(): MemoryRecordView[] {
  const source = {
    sessionId: 'session-mock',
    messageIds: ['msg-1'],
    artifactRef: null,
  }
  return [
    {
      memoryId: 'mem-1',
      scope: 'user',
      scopeKey: null,
      kind: 'preference',
      content: '偏好简洁的中文回答，先给结论再给步骤。',
      tags: ['style', 'chinese'],
      importance: 0.8,
      durability: 'permanent',
      source,
      supersedes: [],
      supersededBy: null,
      accessCount: 4,
      lastAccessedAt: '2026-12-07T08:00:00Z',
      createdAt: '2026-12-01T08:00:00Z',
      forgottenAt: null,
      status: 'active',
    },
    {
      memoryId: 'mem-2',
      scope: 'project',
      scopeKey: 'witcode',
      kind: 'convention',
      content: '提交前运行 cargo fmt、clippy 与相关测试。',
      tags: ['rust', 'ci'],
      importance: 0.9,
      durability: 'long',
      source,
      supersedes: [],
      supersededBy: null,
      accessCount: 9,
      lastAccessedAt: '2026-12-07T09:00:00Z',
      createdAt: '2026-12-02T08:00:00Z',
      forgottenAt: null,
      status: 'active',
    },
    {
      memoryId: 'mem-3',
      scope: 'workspace',
      scopeKey: 'witcode',
      kind: 'decision',
      content: 'P14 UI 沿用 H2 token，新样式使用 partner-/memory- 前缀。',
      tags: ['ui', 'p14'],
      importance: 0.7,
      durability: 'long',
      source,
      supersedes: [],
      supersededBy: null,
      accessCount: 2,
      lastAccessedAt: '2026-12-06T08:00:00Z',
      createdAt: '2026-12-06T08:00:00Z',
      forgottenAt: null,
      status: 'active',
    },
    {
      memoryId: 'mem-4',
      scope: 'local',
      scopeKey: null,
      kind: 'episode',
      content: '本地演示：审批卡在窄面板里需要收紧内边距。',
      tags: ['ui'],
      importance: 0.4,
      durability: 'session',
      source,
      supersedes: [],
      supersededBy: null,
      accessCount: 0,
      lastAccessedAt: null,
      createdAt: '2026-12-07T07:30:00Z',
      forgottenAt: null,
      status: 'active',
    },
  ]
}

function seedCandidates(): MemoryCandidateView[] {
  return [
    {
      candidateId: 'cand-1',
      record: {
        memoryId: 'mem-cand-1',
        scope: 'project',
        scopeKey: 'witcode',
        kind: 'convention',
        content: '新增 UI 组件必须同时补组件测试。',
        tags: ['ui', 'tests'],
        importance: 0.75,
        durability: 'long',
        source: {
          sessionId: 'session-mock',
          messageIds: ['msg-7'],
          artifactRef: null,
        },
        supersedes: [],
        supersededBy: null,
        accessCount: 0,
        lastAccessedAt: null,
        createdAt: '2026-12-07T09:30:00Z',
        forgottenAt: null,
        status: 'pending',
      },
      confidence: 0.83,
      reason: '检测到“必须”约定句式',
    },
    {
      candidateId: 'cand-2',
      record: {
        memoryId: 'mem-cand-2',
        scope: 'user',
        scopeKey: null,
        kind: 'preference',
        content: '偏好审阅时先看风险再看改动。',
        tags: ['review'],
        importance: 0.6,
        durability: 'long',
        source: {
          sessionId: 'session-mock',
          messageIds: ['msg-9'],
          artifactRef: null,
        },
        supersedes: [],
        supersededBy: null,
        accessCount: 0,
        lastAccessedAt: null,
        createdAt: '2026-12-07T09:40:00Z',
        forgottenAt: null,
        status: 'pending',
      },
      confidence: 0.61,
      reason: '检测到“偏好”句式',
    },
  ]
}

/** Mock memory store used by `vite dev`; host mode never touches it. */
function createMockMemoryApi(): MemoryApi {
  let records = seedRecords()
  let candidates = seedCandidates()
  let counter = 0

  const active = (record: MemoryRecordView): boolean =>
    record.status === 'active' &&
    record.forgottenAt === null &&
    record.supersededBy === null

  return {
    mode: 'mock',

    list: async (filter) => {
      return records.filter((record) => {
        if (!active(record)) return false
        if (filter?.scope !== undefined && record.scope !== filter.scope) {
          return false
        }
        if (filter?.kind !== undefined && record.kind !== filter.kind) {
          return false
        }
        return true
      })
    },

    candidates: async (sessionId) =>
      sessionId === null ? [] : candidates.map((candidate) => ({ ...candidate })),

    add: async (input: MemoryWriteInput) => {
      counter += 1
      const memoryId = `mem-mock-${counter}`
      if (input.supersedes.length > 0) {
        const replaced = new Set(input.supersedes)
        records = records.map((record) =>
          replaced.has(record.memoryId)
            ? { ...record, supersededBy: memoryId }
            : record,
        )
      }
      const record: MemoryRecordView = {
        memoryId,
        scope: input.scope,
        scopeKey: input.scopeKey,
        kind: input.kind,
        content: input.content,
        tags: [...input.tags],
        importance: input.importance,
        durability: input.durability,
        source: {
          sessionId: 'session-mock',
          messageIds: [],
          artifactRef: null,
        },
        supersedes: [...input.supersedes],
        supersededBy: null,
        accessCount: 0,
        lastAccessedAt: null,
        createdAt: new Date().toISOString(),
        forgottenAt: null,
        status: 'active',
      }
      records = [record, ...records]
      return record
    },

    confirm: async (candidateId) => {
      const candidate = candidates.find(
        (item) => item.candidateId === candidateId,
      )
      if (candidate === undefined) {
        throw new Error(`候选不存在：${candidateId}`)
      }
      candidates = candidates.filter(
        (item) => item.candidateId !== candidateId,
      )
      const confirmed: MemoryRecordView = {
        ...candidate.record,
        status: 'active',
      }
      records = [confirmed, ...records]
      return confirmed
    },

    reject: async (candidateId) => {
      candidates = candidates.filter(
        (item) => item.candidateId !== candidateId,
      )
    },

    forget: async (id) => {
      const forgottenAt = new Date().toISOString()
      records = records.map((record) =>
        record.memoryId === id
          ? { ...record, forgottenAt, status: 'forgotten' as MemoryStatus }
          : record,
      )
    },

    forgetScope: async (scope, scopeKey) => {
      const forgottenAt = new Date().toISOString()
      let count = 0
      records = records.map((record) => {
        const matches =
          record.scope === scope &&
          (scopeKey === null || record.scopeKey === scopeKey) &&
          active(record)
        if (!matches) return record
        count += 1
        return { ...record, forgottenAt, status: 'forgotten' as MemoryStatus }
      })
      return count
    },

    recall: async (query, topK) => {
      const terms = query
        .toLowerCase()
        .split(/\s+/)
        .filter((term) => term.length > 0)
      if (terms.length === 0 || topK <= 0) return []
      const results: RecalledMemoryView[] = []
      for (const record of records) {
        if (!active(record)) continue
        const haystack = `${record.content} ${record.tags.join(' ')}`.toLowerCase()
        const matchedTerms = terms.filter((term) => haystack.includes(term))
        if (matchedTerms.length === 0) continue
        const score = Math.min(
          1,
          (matchedTerms.length / terms.length) * 0.8 + record.importance * 0.2,
        )
        results.push({
          record,
          score,
          matchedTerms,
          vectorRef: `vectors/${record.memoryId}.json`,
        })
      }
      results.sort((left, right) => right.score - left.score)
      return results.slice(0, Math.max(1, Math.min(topK, 50)))
    },

    setIncognito: async () => {
      // Incognito is enforced by the engine; the mock only acknowledges it.
    },
  }
}

export function createMemoryApi(): MemoryApi {
  return hasTauriRuntime() ? createTauriMemoryApi() : createMockMemoryApi()
}

/** Normalizes command failures for the memory tab. */
export function memoryErrorMessage(error: unknown): string {
  return formatError(error)
}

/** Draft helper so callers never forget the supersede array shape. */
export function draftToWrite(
  draft: MemoryDraft,
  supersedes: string[] = [],
): MemoryWriteInput {
  return { ...draft, supersedes }
}
