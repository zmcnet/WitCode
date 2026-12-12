/**
 * Partner consult transport (decision 0016 §3).
 *
 * Commands are wired here instead of lib/hostCommands because lib is frozen for
 * P14. In plain `vite dev` an in-memory mock keeps the tab demonstrable.
 */
import { invoke } from '@tauri-apps/api/core'
import { formatError } from '../lib/transport'
import { hasTauriRuntime } from '../lib/tauri'
import {
  normalizeConsultPanel,
  normalizeConsultPanels,
  normalizePartnerProfiles,
  type ConsultPanelView,
  type PartnerConsultResultView,
  type PartnerProfileView,
  type ProjectionVerbosity,
  type QuorumKind,
} from './types'

export interface ConsultInput {
  question: string
  quorum: QuorumKind
  verbosity: ProjectionVerbosity
  /** Omit to let the host select every enabled partner. */
  partnerIds?: string[]
}

export interface PartnerApi {
  readonly mode: 'tauri' | 'mock'
  list: () => Promise<PartnerProfileView[]>
  consult: (input: ConsultInput) => Promise<ConsultPanelView>
  /** Consultation history rebuilt from `partner/consulted` events. */
  panels: (sessionId: string | null) => Promise<ConsultPanelView[]>
}

function createTauriPartnerApi(): PartnerApi {
  return {
    mode: 'tauri',

    list: async () =>
      normalizePartnerProfiles(await invoke<unknown>('partner_list')),

    consult: async (input) => {
      const args: Record<string, unknown> = {
        question: input.question,
        quorum: input.quorum,
        verbosity: input.verbosity,
      }
      if (input.partnerIds !== undefined && input.partnerIds.length > 0) {
        args.partnerIds = input.partnerIds
      }
      return normalizeConsultPanel(await invoke<unknown>('partner_consult', args))
    },

    panels: async (sessionId) => {
      if (sessionId === null || sessionId.length === 0) return []
      return normalizeConsultPanels(
        await invoke<unknown>('partner_panels', { sessionId }),
      )
    },
  }
}

const MOCK_PROFILES: readonly PartnerProfileView[] = [
  {
    id: 'architect',
    displayName: '架构师',
    description: '评估方案边界与长期可维护性',
    model: 'mock-standard',
    tags: ['architecture', 'design'],
    verbosity: 'std',
    enabled: true,
  },
  {
    id: 'reviewer',
    displayName: '代码审阅',
    description: '关注正确性、测试与回滚路径',
    model: 'mock-standard',
    tags: ['review', 'tests'],
    verbosity: 'std',
    enabled: true,
  },
  {
    id: 'security',
    displayName: '安全审阅',
    description: '检查权限边界、密钥与危险操作',
    model: 'mock-standard',
    tags: ['security', 'risk'],
    verbosity: 'deep',
    enabled: true,
  },
  {
    id: 'legacy',
    displayName: '旧版顾问',
    description: '已停用的伙伴（仅展示状态）',
    model: 'mock-economy',
    tags: ['legacy'],
    verbosity: 'min',
    enabled: false,
  },
]

function mockResult(
  profile: PartnerProfileView,
  question: string,
): PartnerConsultResultView {
  return {
    verdict: profile.id === 'security' ? 'conditional' : 'approve',
    guidance:
      profile.id === 'security'
        ? `针对“${question}”：方向可行，但需要先补齐失败路径与权限边界，再进入实现。`
        : `针对“${question}”：建议按最小闭环推进，并在合并前补测试。`,
    risks:
      profile.id === 'architect'
        ? []
        : [
            {
              description:
                profile.id === 'security'
                  ? '伙伴咨询结果不执行工具，仍需人工确认写入范围'
                  : '变更缺少回滚验证时可能放大回归风险',
              severity: profile.id === 'security' ? 'high' : 'medium',
              evidence: [
                {
                  path: 'data/decisions/0016-p14-partner-memory-contract.md',
                  startLine: 43,
                  endLine: 66,
                  excerpt: 'PartnerBroker 不执行工具、不写工作区',
                  snapshotDigest: 'mock-snapshot',
                },
              ],
            },
          ],
    confidence: profile.id === 'security' ? 0.68 : 0.82,
    assumptions: ['当前工作区已通过信任检查', '审批仍走既有闭集'],
    blocking: false,
    requestedInfo: [],
  }
}

function createMockPartnerApi(): PartnerApi {
  const panelsBySession = new Map<string, ConsultPanelView[]>()
  let activeSessionId: string | null = null

  return {
    mode: 'mock',

    list: async () => MOCK_PROFILES.map((profile) => ({ ...profile })),

    consult: async (input) => {
      const selected =
        input.partnerIds === undefined || input.partnerIds.length === 0
          ? MOCK_PROFILES.filter((profile) => profile.enabled)
          : MOCK_PROFILES.filter((profile) =>
              input.partnerIds?.includes(profile.id),
            )
      const now = new Date().toISOString()
      const decisionPointId = `mock-${Date.now().toString(36)}`
      const results = selected.map((profile) => ({
        profile,
        result: mockResult(profile, input.question),
      }))
      const first = results[0]
      const panel: ConsultPanelView = {
        decisionPointId,
        quorum: {
          kind: input.quorum,
          min:
            input.quorum === 'all'
              ? Math.max(1, selected.length)
              : input.quorum === 'majority'
                ? Math.max(1, Math.ceil(selected.length / 2))
                : 1,
        },
        quorumMet: results.length > 0,
        envelopes: results.map(({ profile, result }) => ({
          partnerId: profile.id,
          profileId: profile.id,
          transport: 'primary',
          attempt: 1,
          status: 'ok',
          result,
          validationErrors: [],
          startedAt: now,
          endedAt: now,
        })),
        synthesis:
          first === undefined
            ? null
            : {
                verdict: results.some(
                  ({ result }) => result.verdict === 'conditional',
                )
                  ? 'conditional'
                  : first.result.verdict,
                guidance: first.result.guidance,
                dissent:
                  results.length > 1
                    ? ['架构师：建议先补一个失败路径的集成测试，再扩大范围。']
                    : [],
                blockingRisks: results
                  .flatMap(({ result }) => result.risks)
                  .filter((risk) => risk.severity === 'high'),
              },
        createdAt: now,
      }
      if (activeSessionId !== null) {
        const existing = panelsBySession.get(activeSessionId) ?? []
        panelsBySession.set(activeSessionId, [panel, ...existing])
      }
      return panel
    },

    panels: async (sessionId) => {
      activeSessionId = sessionId
      if (sessionId === null) return []
      return [...(panelsBySession.get(sessionId) ?? [])]
    },
  }
}

export function createPartnerApi(): PartnerApi {
  return hasTauriRuntime() ? createTauriPartnerApi() : createMockPartnerApi()
}

/** Normalizes command failures for the partner tab. */
export function partnerErrorMessage(error: unknown): string {
  return formatError(error)
}
