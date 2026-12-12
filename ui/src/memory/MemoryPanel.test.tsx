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
import { MemoryPanel } from './MemoryPanel'
import type { MemoryApi } from './api'
import type {
  MemoryCandidateView,
  MemoryRecordView,
  RecalledMemoryView,
} from './types'

function makeRecord(
  overrides: Partial<MemoryRecordView> = {},
): MemoryRecordView {
  return {
    memoryId: 'mem-user',
    scope: 'user',
    scopeKey: null,
    kind: 'preference',
    content: '偏好简洁的中文回答',
    tags: ['style'],
    importance: 0.8,
    durability: 'permanent',
    source: {
      sessionId: 'session-1',
      messageIds: ['msg-1'],
      artifactRef: null,
    },
    supersedes: [],
    supersededBy: null,
    accessCount: 3,
    lastAccessedAt: '2026-12-07T08:00:00Z',
    createdAt: '2026-12-01T08:00:00Z',
    forgottenAt: null,
    status: 'active',
    ...overrides,
  }
}

const USER_RECORD = makeRecord()
const PROJECT_RECORD = makeRecord({
  memoryId: 'mem-project',
  scope: 'project',
  scopeKey: 'witcode',
  kind: 'convention',
  content: '提交前运行 cargo fmt 与 clippy',
  tags: ['rust', 'ci'],
  importance: 0.9,
  source: {
    sessionId: 'session-1',
    messageIds: ['msg-2'],
    artifactRef: null,
  },
  createdAt: '2026-12-02T08:00:00Z',
})

const CANDIDATE: MemoryCandidateView = {
  candidateId: 'cand-1',
  record: makeRecord({
    memoryId: 'mem-cand-1',
    scope: 'project',
    scopeKey: 'witcode',
    kind: 'convention',
    content: '新增 UI 组件必须补组件测试',
    tags: ['ui', 'tests'],
    status: 'pending',
  }),
  confidence: 0.83,
  reason: '检测到“必须”约定句式',
}

const RECALLED: RecalledMemoryView = {
  record: PROJECT_RECORD,
  score: 0.812,
  matchedTerms: ['cargo'],
  vectorRef: 'vectors/mem-project.json',
}

function makeApi(overrides: Partial<MemoryApi> = {}): MemoryApi {
  return {
    mode: 'mock',
    list: vi.fn(async () => [USER_RECORD, PROJECT_RECORD]),
    candidates: vi.fn(async () => [CANDIDATE]),
    add: vi.fn(async () => USER_RECORD),
    confirm: vi.fn(async () => USER_RECORD),
    reject: vi.fn(async () => {}),
    forget: vi.fn(async () => {}),
    forgetScope: vi.fn(async () => 1),
    recall: vi.fn(async () => [RECALLED]),
    setIncognito: vi.fn(async () => {}),
    ...overrides,
  }
}

function recordCard(memoryId: string): HTMLElement {
  return screen.getByLabelText(`记忆 ${memoryId}`)
}

async function openCreateForm(): Promise<HTMLElement> {
  fireEvent.click(screen.getByRole('button', { name: '新增记忆' }))
  return screen.getByRole('form', { name: '新增记忆' })
}

afterEach(cleanup)

describe('MemoryPanel — candidates and records', () => {
  it('lists candidates and groups active records by scope', async () => {
    const api = makeApi()
    const { container } = render(<MemoryPanel sessionId="s1" api={api} />)

    expect(await screen.findByText('偏好简洁的中文回答')).toBeTruthy()
    expect(screen.getByText('待审核候选 · 1')).toBeTruthy()
    expect(screen.getByText('新增 UI 组件必须补组件测试')).toBeTruthy()
    expect(screen.getByText('置信度 83%')).toBeTruthy()
    const groupTitles = Array.from(
      container.querySelectorAll('.memory-group-title'),
    ).map((element) => element.textContent ?? '')
    expect(groupTitles.some((title) => title.includes('用户'))).toBe(true)
    expect(groupTitles.some((title) => title.includes('项目'))).toBe(true)
    expect(screen.getByText('scope key: witcode')).toBeTruthy()
    expect(screen.getByText('mem-user')).toBeTruthy()
    expect(screen.getAllByText('来源：session-1')).toHaveLength(2)
  })

  it('confirms and rejects candidates through the host', async () => {
    const api = makeApi()
    render(<MemoryPanel sessionId="s1" api={api} />)
    await screen.findByText('新增 UI 组件必须补组件测试')

    const candidate = screen.getByLabelText('候选 cand-1')
    fireEvent.click(within(candidate).getByRole('button', { name: '确认' }))

    await waitFor(() => {
      expect(api.confirm).toHaveBeenCalledWith('cand-1')
    })
    expect(await screen.findByText('已确认并写入记忆。')).toBeTruthy()

    fireEvent.click(within(candidate).getByRole('button', { name: '拒绝' }))
    await waitFor(() => {
      expect(api.reject).toHaveBeenCalledWith('cand-1')
    })
  })

  it('filters records by content and tags', async () => {
    const api = makeApi()
    render(<MemoryPanel sessionId="s1" api={api} />)
    await screen.findByText('偏好简洁的中文回答')

    fireEvent.change(screen.getByLabelText('搜索记忆'), {
      target: { value: 'cargo' },
    })
    expect(screen.queryByText('偏好简洁的中文回答')).toBeNull()
    expect(screen.getByText('提交前运行 cargo fmt 与 clippy')).toBeTruthy()

    fireEvent.change(screen.getByLabelText('搜索记忆'), {
      target: { value: 'style' },
    })
    expect(screen.getByText('偏好简洁的中文回答')).toBeTruthy()
    expect(screen.queryByText('提交前运行 cargo fmt 与 clippy')).toBeNull()
  })

  it('shows load failures with retryable errors', async () => {
    const list = vi
      .fn<MemoryApi['list']>()
      .mockRejectedValueOnce(new Error('memory store unavailable'))
      .mockResolvedValueOnce([])
    const api = makeApi({ list })
    render(<MemoryPanel sessionId="s1" api={api} />)

    const alert = await screen.findByRole('alert')
    expect(alert.textContent).toContain('memory store unavailable')
    fireEvent.click(within(alert).getByRole('button', { name: '重试' }))

    expect(
      await screen.findByText(
        '暂无活跃记忆；对话中抽取的候选会先进入审核区。',
      ),
    ).toBeTruthy()
  })
})

describe('MemoryPanel — writing', () => {
  it('creates a project memory with a scope key and parsed tags', async () => {
    const api = makeApi()
    render(<MemoryPanel sessionId="s1" api={api} />)
    await screen.findByText('偏好简洁的中文回答')

    const form = await openCreateForm()
    fireEvent.change(within(form).getByLabelText('作用域'), {
      target: { value: 'project' },
    })
    fireEvent.change(
      within(form).getByLabelText('scope key（仓库/工作区标识）'),
      { target: { value: 'witcode' } },
    )
    fireEvent.change(within(form).getByLabelText('类型'), {
      target: { value: 'decision' },
    })
    fireEvent.change(within(form).getByLabelText('持久性'), {
      target: { value: 'permanent' },
    })
    fireEvent.change(within(form).getByLabelText('重要度（0–1）'), {
      target: { value: '0.9' },
    })
    fireEvent.change(within(form).getByLabelText('标签（逗号分隔）'), {
      target: { value: 'rust, ui，rust' },
    })
    fireEvent.change(within(form).getByLabelText('内容'), {
      target: { value: '新组件必须补测试' },
    })
    fireEvent.click(within(form).getByRole('button', { name: '保存记忆' }))

    await waitFor(() => {
      expect(api.add).toHaveBeenCalledWith({
        scope: 'project',
        scopeKey: 'witcode',
        kind: 'decision',
        durability: 'permanent',
        importance: 0.9,
        tags: ['rust', 'ui'],
        content: '新组件必须补测试',
        supersedes: [],
      })
    })
    expect(await screen.findByText('记忆已保存。')).toBeTruthy()
  })

  it('validates a missing project scope key before calling the host', async () => {
    const api = makeApi()
    render(<MemoryPanel sessionId="s1" api={api} />)
    await screen.findByText('偏好简洁的中文回答')

    const form = await openCreateForm()
    fireEvent.change(within(form).getByLabelText('作用域'), {
      target: { value: 'workspace' },
    })
    fireEvent.change(within(form).getByLabelText('内容'), {
      target: { value: '缺少 key 的记忆' },
    })
    fireEvent.click(within(form).getByRole('button', { name: '保存记忆' }))

    expect(
      await within(form).findByText('项目/工作区记忆必须填写 scope key。'),
    ).toBeTruthy()
    expect(api.add).not.toHaveBeenCalled()
  })

  it('edits a record by writing a superseding version', async () => {
    const api = makeApi()
    render(<MemoryPanel sessionId="s1" api={api} />)
    await screen.findByText('偏好简洁的中文回答')

    fireEvent.click(within(recordCard('mem-user')).getByRole('button', {
      name: '编辑',
    }))
    const form = screen.getByRole('form', { name: '编辑记忆' })
    expect(
      (within(form).getByLabelText('内容') as HTMLTextAreaElement).value,
    ).toBe('偏好简洁的中文回答')

    fireEvent.change(within(form).getByLabelText('内容'), {
      target: { value: '偏好更短的结论' },
    })
    fireEvent.click(
      within(form).getByRole('button', { name: '保存新版本' }),
    )

    await waitFor(() => {
      expect(api.add).toHaveBeenCalledWith(
        expect.objectContaining({
          content: '偏好更短的结论',
          supersedes: ['mem-user'],
        }),
      )
    })
    expect(
      await screen.findByText('已写入新版本；旧记录被取代，不再参与召回。'),
    ).toBeTruthy()
  })

  it('requires a second confirmation before forgetting a record', async () => {
    const api = makeApi()
    render(<MemoryPanel sessionId="s1" api={api} />)
    await screen.findByText('偏好简洁的中文回答')

    const card = recordCard('mem-user')
    fireEvent.click(within(card).getByRole('button', { name: '遗忘' }))
    expect(api.forget).not.toHaveBeenCalled()

    const dialog = within(card).getByRole('alertdialog')
    fireEvent.click(within(dialog).getByRole('button', { name: '确认遗忘' }))

    await waitFor(() => {
      expect(api.forget).toHaveBeenCalledWith('mem-user')
    })
    expect(
      await screen.findByText('已遗忘该记忆（软删除，不再参与召回）。'),
    ).toBeTruthy()
  })

  it('requires confirmation before a scope cascade forget', async () => {
    const api = makeApi()
    render(<MemoryPanel sessionId="s1" api={api} />)
    await screen.findByText('偏好简洁的中文回答')

    const buttons = screen.getAllByRole('button', { name: '遗忘此作用域' })
    fireEvent.click(buttons[1] as HTMLElement)

    const dialog = screen.getByRole('alertdialog', {
      name: '确认级联遗忘',
    })
    fireEvent.click(
      within(dialog).getByRole('button', { name: '确认级联遗忘' }),
    )

    await waitFor(() => {
      expect(api.forgetScope).toHaveBeenCalledWith('project', 'witcode')
    })
    expect(
      await screen.findByText('已级联遗忘 1 条记忆（软删除）。'),
    ).toBeTruthy()
  })
})

describe('MemoryPanel — recall and incognito', () => {
  it('previews recall with score and matched terms', async () => {
    const api = makeApi()
    const { container } = render(<MemoryPanel sessionId="s1" api={api} />)
    await screen.findByText('偏好简洁的中文回答')

    fireEvent.change(screen.getByLabelText('召回查询'), {
      target: { value: 'cargo' },
    })
    fireEvent.change(screen.getByLabelText('召回 top-k'), {
      target: { value: '3' },
    })
    fireEvent.click(screen.getByRole('button', { name: '预览召回' }))

    await waitFor(() => {
      expect(api.recall).toHaveBeenCalledWith('cargo', 3)
    })
    expect(await screen.findByText('得分 0.812')).toBeTruthy()
    expect(screen.getByText('命中：cargo')).toBeTruthy()
    const recallList = container.querySelector('.memory-recall-list')
    expect(recallList?.textContent).toContain('提交前运行 cargo fmt 与 clippy')
  })

  it('toggles incognito for the current session and reports zero read/write', async () => {
    const api = makeApi()
    render(<MemoryPanel sessionId="s1" api={api} />)
    await screen.findByText('偏好简洁的中文回答')

    const toggle = screen.getByLabelText(
      'Incognito（当前会话）',
    ) as HTMLInputElement
    fireEvent.click(toggle)

    await waitFor(() => {
      expect(api.setIncognito).toHaveBeenCalledWith('s1', true)
    })
    expect(toggle.checked).toBe(true)
    expect(
      await screen.findByText(
        'Incognito 已开启：本会话零召回、零抽取、零写入。',
      ),
    ).toBeTruthy()
    expect(
      screen.getByText('本会话零召回、零抽取、零写入；关闭后恢复。'),
    ).toBeTruthy()
  })

  it('disables incognito without an open session', async () => {
    const api = makeApi()
    render(<MemoryPanel sessionId={null} api={api} />)

    const toggle = screen.getByLabelText(
      'Incognito（当前会话）',
    ) as HTMLInputElement
    expect(toggle.disabled).toBe(true)
    expect(
      screen.getByText('打开会话后可审核自动抽取的记忆候选。'),
    ).toBeTruthy()
    expect(
      screen.getByText('打开会话后可切换 Incognito。'),
    ).toBeTruthy()
  })
})
