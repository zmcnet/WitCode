// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from 'vitest'
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from '@testing-library/react'
import { PartnerPanel } from './PartnerPanel'
import type { PartnerApi } from './api'
import type {
  ConsultPanelView,
  PartnerConsultResultView,
  PartnerProfileView,
} from './types'

const PROFILES: PartnerProfileView[] = [
  {
    id: 'architect',
    displayName: '架构师',
    description: '评估方案边界',
    model: 'mock-standard',
    tags: ['architecture', 'design'],
    verbosity: 'std',
    enabled: true,
  },
  {
    id: 'reviewer',
    displayName: '代码审阅',
    description: '关注正确性',
    model: 'mock-standard',
    tags: ['review'],
    verbosity: 'std',
    enabled: true,
  },
  {
    id: 'security',
    displayName: '安全审阅',
    description: '检查权限边界',
    model: 'mock-standard',
    tags: ['security', 'risk'],
    verbosity: 'deep',
    enabled: true,
  },
  {
    id: 'legacy',
    displayName: '旧版顾问',
    description: '旧版伙伴',
    model: 'mock-economy',
    tags: ['legacy'],
    verbosity: 'min',
    enabled: false,
  },
]

const RESULT: PartnerConsultResultView = {
  verdict: 'approve',
  guidance: '首个伙伴建议按最小闭环推进。',
  risks: [
    {
      description: '变更缺少回滚验证',
      severity: 'medium',
      evidence: [
        {
          path: 'crates/core/src/partner',
          startLine: null,
          endLine: null,
          excerpt: null,
          snapshotDigest: 'digest-1',
        },
      ],
    },
  ],
  confidence: 0.82,
  assumptions: ['当前工作区已通过信任检查'],
  blocking: false,
  requestedInfo: ['需要确认回滚路径'],
}

const PANEL: ConsultPanelView = {
  decisionPointId: 'dp-1',
  quorum: { kind: 'majority', min: 2 },
  quorumMet: true,
  envelopes: [
    {
      partnerId: 'architect',
      profileId: 'architect',
      transport: 'primary',
      attempt: 1,
      status: 'ok',
      result: RESULT,
      validationErrors: [],
      startedAt: '2026-12-07T10:00:00Z',
      endedAt: '2026-12-07T10:00:02Z',
    },
    {
      partnerId: 'reviewer',
      profileId: 'reviewer',
      transport: 'fallback',
      attempt: 2,
      status: 'timeout',
      result: null,
      validationErrors: ['bad json'],
      startedAt: '2026-12-07T10:00:02Z',
      endedAt: '2026-12-07T10:00:12Z',
    },
  ],
  synthesis: {
    verdict: 'conditional',
    guidance: '汇总建议：先补测试再合并。',
    dissent: ['少数派：先做回滚验证'],
    blockingRisks: [
      {
        description: '写入范围未确认',
        severity: 'high',
        evidence: [
          {
            path: 'src/a.ts',
            startLine: 3,
            endLine: 5,
            excerpt: 'TODO: confirm scope',
            snapshotDigest: 'digest-1',
          },
        ],
      },
    ],
  },
  createdAt: '2026-12-07T10:00:02Z',
}

function makeApi(overrides: Partial<PartnerApi> = {}): PartnerApi {
  return {
    mode: 'mock',
    list: vi.fn(async () => PROFILES),
    consult: vi.fn(async () => PANEL),
    panels: vi.fn(async () => []),
    ...overrides,
  }
}

afterEach(cleanup)

describe('PartnerPanel', () => {
  it('lists profiles with tags, enabled state and an empty history', async () => {
    const api = makeApi()
    render(<PartnerPanel sessionId="s1" api={api} />)

    expect(await screen.findByText('架构师')).toBeTruthy()
    expect(screen.getByText('design')).toBeTruthy()
    expect(screen.getByText('已停用')).toBeTruthy()
    expect(screen.getByText('本会话暂无咨询记录。')).toBeTruthy()

    const legacy = screen.getByLabelText(
      '选择伙伴 旧版顾问',
    ) as HTMLInputElement
    expect(legacy.disabled).toBe(true)
    expect(await screen.findByText(/已选 3 \/ 3 个伙伴/)).toBeTruthy()
    expect(api.list).toHaveBeenCalledTimes(1)
  })

  it('submits a consult and renders verdict, risks, evidence and dissent', async () => {
    const api = makeApi()
    render(<PartnerPanel sessionId="s1" api={api} />)

    await screen.findByText('架构师')
    fireEvent.change(screen.getByLabelText('问题'), {
      target: { value: '是否可以直接改投影器？' },
    })
    fireEvent.change(screen.getByLabelText('投影详细度'), {
      target: { value: 'deep' },
    })
    fireEvent.change(screen.getByLabelText('裁决门槛'), {
      target: { value: 'all' },
    })
    fireEvent.click(screen.getByLabelText('选择伙伴 代码审阅'))
    fireEvent.click(screen.getByRole('button', { name: '咨询' }))

    await waitFor(() => {
      expect(api.consult).toHaveBeenCalledWith({
        question: '是否可以直接改投影器？',
        quorum: 'all',
        verbosity: 'deep',
        partnerIds: ['architect', 'security'],
      })
    })

    const card = await screen.findByLabelText('伙伴咨询结果')
    expect(within(card).getByText('有条件批准')).toBeTruthy()
    expect(within(card).getByText('汇总建议：先补测试再合并。')).toBeTruthy()
    expect(within(card).getByText('写入范围未确认')).toBeTruthy()
    expect(within(card).getByText('高')).toBeTruthy()
    expect(within(card).getByText('src/a.ts:3-5')).toBeTruthy()
    expect(within(card).getByText('少数派：先做回滚验证')).toBeTruthy()
    expect(within(card).getByText('当前工作区已通过信任检查')).toBeTruthy()
    expect(within(card).getByText('需要确认回滚路径')).toBeTruthy()
    expect(within(card).getByText('超时')).toBeTruthy()
    expect(within(card).getByText(/顺延 · 第 2 次/)).toBeTruthy()
    expect(within(card).getByText(/校验未通过：bad json/)).toBeTruthy()
  })

  it('keeps host failures readable and retries the same consult', async () => {
    const consult = vi
      .fn<PartnerApi['consult']>()
      .mockRejectedValueOnce(new Error('伙伴服务不可用'))
      .mockResolvedValueOnce(PANEL)
    const api = makeApi({ consult })
    render(<PartnerPanel sessionId="s1" api={api} />)

    await screen.findByText('架构师')
    fireEvent.change(screen.getByLabelText('问题'), {
      target: { value: '检查这个方案' },
    })
    fireEvent.click(screen.getByRole('button', { name: '咨询' }))

    expect((await screen.findByRole('alert')).textContent).toContain(
      '伙伴服务不可用',
    )
    fireEvent.click(screen.getByRole('button', { name: '重试' }))

    expect(await screen.findByLabelText('伙伴咨询结果')).toBeTruthy()
    expect(consult).toHaveBeenCalledTimes(2)
    expect(consult.mock.calls[1]?.[0]).toEqual(consult.mock.calls[0]?.[0])
  })

  it('reloads history when the session changes and expands an entry', async () => {
    const panels = vi.fn<PartnerApi['panels']>(async (sessionId) =>
      sessionId === 's2' ? [PANEL] : [],
    )
    const api = makeApi({ panels })
    const { rerender } = render(<PartnerPanel sessionId="s1" api={api} />)

    expect(await screen.findByText('本会话暂无咨询记录。')).toBeTruthy()

    rerender(<PartnerPanel sessionId="s2" api={api} />)

    expect(await screen.findByText('dp-1')).toBeTruthy()
    expect(panels).toHaveBeenLastCalledWith('s2')

    fireEvent.click(screen.getByRole('button', { name: /dp-1/ }))
    expect(await screen.findByText('汇总建议：先补测试再合并。')).toBeTruthy()
  })

  it('shows an empty registry and a list error with retry', async () => {
    const list = vi
      .fn<PartnerApi['list']>()
      .mockRejectedValueOnce(new Error('registry down'))
      .mockResolvedValueOnce([])
    const api = makeApi({ list })
    render(<PartnerPanel sessionId="s1" api={api} />)

    const alert = await screen.findByRole('alert')
    expect(alert.textContent).toContain('registry down')
    fireEvent.click(within(alert).getByRole('button', { name: '重试' }))

    expect(await screen.findByText('宿主未配置伙伴。')).toBeTruthy()
    expect(list).toHaveBeenCalledTimes(2)
  })

  it('blocks an empty question before calling the host', async () => {
    const api = makeApi()
    render(<PartnerPanel sessionId="s1" api={api} />)
    await screen.findByText('架构师')

    expect(
      (screen.getByRole('button', { name: '咨询' }) as HTMLButtonElement)
        .disabled,
    ).toBe(true)
    fireEvent.submit(screen.getByRole('form', { name: '伙伴咨询' }))

    expect(api.consult).not.toHaveBeenCalled()
    expect((await screen.findByRole('alert')).textContent).toContain(
      '请输入要咨询的问题。',
    )
  })

  it('requires an open session before consulting', async () => {
    const api = makeApi()
    render(<PartnerPanel sessionId={null} api={api} />)
    await screen.findByText('架构师')

    expect(screen.getByText('请先打开一个会话再发起咨询。')).toBeTruthy()
    fireEvent.change(screen.getByLabelText('问题'), {
      target: { value: '能否开始？' },
    })
    expect(
      (screen.getByRole('button', { name: '咨询' }) as HTMLButtonElement)
        .disabled,
    ).toBe(true)
    expect(api.consult).not.toHaveBeenCalled()
  })
})
