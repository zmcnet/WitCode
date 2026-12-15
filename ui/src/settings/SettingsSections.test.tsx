// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from 'vitest'
import { useState } from 'react'
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from '@testing-library/react'
import { AppearanceSection } from './AppearanceSection'
import { McpServersSection } from './McpServersSection'
import { MemorySettingsSection } from './MemorySettingsSection'
import { RegularSection } from './RegularSection'
import { SettingsPanel } from './SettingsPanel'
import type { SettingsApi } from './api'
import type { McpApi } from './mcpApi'
import { defaultSettings, type Settings } from './types'

interface HarnessProps {
  onChange?: (patch: Partial<Settings>) => void
  initial?: Settings
}

/** Mirrors SettingsPanel's draft ownership so controlled inputs update. */
function Harness({ onChange, initial }: HarnessProps) {
  const [draft, setDraft] = useState<Settings>(initial ?? defaultSettings())
  return (
    <MemorySettingsSection
      draft={draft}
      updateSettings={(patch) => {
        setDraft((current) => ({ ...current, ...patch }))
        onChange?.(patch)
      }}
    />
  )
}

function makeSettingsApi(settings: Settings = defaultSettings()): SettingsApi {
  return {
    mode: 'tauri',
    get: vi.fn(async () => ({
      settings,
      secrets: { initialized: true, unlocked: true },
      configuredProviders: [],
    })),
    save: vi.fn(async () => {}),
    initialize: vi.fn(async () => {}),
    unlock: vi.fn(async () => {}),
    lock: vi.fn(async () => {}),
    setApiKey: vi.fn(async () => {}),
    clearApiKey: vi.fn(async () => {}),
    testProvider: vi.fn(async () => ({
      ok: true,
      latencyMs: 0,
      model: '',
      error: null,
    })),
  }
}

afterEach(cleanup)

describe('McpServersSection — 安装与确认入口', () => {
  it('展示添加表单，并对 pending 项提供确认入口', async () => {
    const api: McpApi = {
      mode: 'tauri',
      list: vi.fn(async () => [
        {
          id: 'remote-docs',
          name: 'Remote Docs',
          transportKind: 'http',
          state: 'pending',
          connected: false,
          toolCount: 0,
          granted: false,
          allowedTools: [],
          envKeys: [],
          declarationDigest: 'sha256:abc',
          transport: { url: 'https://example.com/mcp' },
        },
      ]),
      install: vi.fn(async () => {
        throw new Error('unexpected')
      }),
      confirm: vi.fn(async () => {
        throw new Error('unexpected')
      }),
      remove: vi.fn(async () => {}),
    }
    render(<McpServersSection api={api} />)

    expect(screen.getByRole('button', { name: '添加 MCP Server' })).toBeTruthy()
    expect(screen.getByLabelText('Server ID')).toBeTruthy()
    expect(
      await screen.findByRole('button', { name: '确认 MCP 服务器 remote-docs' }),
    ).toBeTruthy()
    expect(api.list).toHaveBeenCalledTimes(1)
  })
})

describe('RegularSection', () => {
  it('edits workspace root, budget, max steps and system prompt', () => {
    const onChange = vi.fn()
    function RegularHarness() {
      const [draft, setDraft] = useState<Settings>(defaultSettings())
      return (
        <RegularSection
          draft={draft}
          budgetNeedsPricing={false}
          activeProvider={null}
          updateSettings={(patch) => {
            setDraft((current) => ({ ...current, ...patch }))
            onChange(patch)
          }}
        />
      )
    }
    render(<RegularHarness />)

    fireEvent.change(screen.getByLabelText('工作区根目录'), {
      target: { value: 'C:/work/demo' },
    })
    expect(onChange).toHaveBeenLastCalledWith({
      workspace_root: 'C:/work/demo',
    })

    fireEvent.change(screen.getByLabelText('会话预算（USD）'), {
      target: { value: '5.5' },
    })
    expect(onChange).toHaveBeenLastCalledWith({ session_budget_usd: 5.5 })

    fireEvent.change(screen.getByLabelText('每 turn 最大步数'), {
      target: { value: '99' },
    })
    expect(onChange).toHaveBeenLastCalledWith({ max_steps_per_turn: 64 })

    fireEvent.change(screen.getByLabelText('System prompt'), {
      target: { value: 'be careful' },
    })
    expect(onChange).toHaveBeenLastCalledWith({ system_prompt: 'be careful' })
  })

  it('toggles streaming_enabled from the streaming switch', () => {
    const onChange = vi.fn()
    function RegularHarness() {
      const [draft, setDraft] = useState<Settings>(defaultSettings())
      return (
        <RegularSection
          draft={draft}
          budgetNeedsPricing={false}
          activeProvider={null}
          updateSettings={(patch) => {
            setDraft((current) => ({ ...current, ...patch }))
            onChange(patch)
          }}
        />
      )
    }
    render(<RegularHarness />)

    const toggle = screen.getByLabelText('流式输出') as HTMLInputElement
    expect(toggle.checked).toBe(true)
    expect(
      screen.getByText(/对支持流式的 provider 逐字显示回复/),
    ).toBeTruthy()

    fireEvent.click(toggle)
    expect(onChange).toHaveBeenLastCalledWith({ streaming_enabled: false })
    expect(toggle.checked).toBe(false)
  })
})

describe('AppearanceSection', () => {
  it('reports the selected theme', () => {
    const onThemeChange = vi.fn()
    render(<AppearanceSection theme="dark" onThemeChange={onThemeChange} />)

    expect(
      screen.getByRole('radio', { name: /^深色/ }).getAttribute('aria-checked'),
    ).toBe('true')

    fireEvent.click(screen.getByRole('radio', { name: /^浅色/ }))
    expect(onThemeChange).toHaveBeenCalledWith('light')
  })
})

describe('MemorySettingsSection — memory policy', () => {
  it('renders the policy defaults from the settings draft', () => {
    render(<Harness />)

    expect(
      (screen.getByLabelText('自动抽取') as HTMLSelectElement).value,
    ).toBe('ask')
    expect(
      (screen.getByLabelText('注入 top-k') as HTMLInputElement).value,
    ).toBe('10')
    expect(
      (screen.getByLabelText('最低召回分') as HTMLInputElement).value,
    ).toBe('0.7')
    expect(
      (screen.getByLabelText('写入前需要人工审核') as HTMLInputElement).checked,
    ).toBe(false)
    expect(
      (screen.getByLabelText('新会话默认开启 Incognito') as HTMLInputElement)
        .checked,
    ).toBe(false)
    for (const label of ['用户', '项目', '工作区', '本地']) {
      expect((screen.getByLabelText(label) as HTMLInputElement).checked).toBe(
        true,
      )
    }
  })

  it('updates the extract mode, review flag and scopes', () => {
    const onChange = vi.fn()
    render(<Harness onChange={onChange} />)

    fireEvent.change(screen.getByLabelText('自动抽取'), {
      target: { value: 'auto' },
    })
    expect(onChange).toHaveBeenLastCalledWith({
      memory_policy: expect.objectContaining({ auto_extract: 'auto' }),
    })

    // auto + no review bypasses the candidate step; the panel warns.
    expect(
      screen.getByText(/自动抽取会跳过审核直接写入记忆/),
    ).toBeTruthy()

    fireEvent.click(screen.getByLabelText('写入前需要人工审核'))
    expect(
      (screen.getByLabelText('写入前需要人工审核') as HTMLInputElement).checked,
    ).toBe(true)
    expect(screen.queryByText(/自动抽取会跳过审核直接写入记忆/)).toBeNull()

    fireEvent.click(screen.getByLabelText('用户'))
    expect(
      (screen.getByLabelText('用户') as HTMLInputElement).checked,
    ).toBe(false)
    const lastPolicy = onChange.mock.calls.at(-1)?.[0]?.memory_policy
    expect(lastPolicy?.scopes_enabled).toEqual([
      'project',
      'workspace',
      'local',
    ])
  })

  it('clamps numeric inputs into their valid ranges', () => {
    const onChange = vi.fn()
    render(<Harness onChange={onChange} />)

    fireEvent.change(screen.getByLabelText('注入 top-k'), {
      target: { value: '999' },
    })
    expect(
      (screen.getByLabelText('注入 top-k') as HTMLInputElement).value,
    ).toBe('50')

    fireEvent.change(screen.getByLabelText('注入 top-k'), {
      target: { value: '0' },
    })
    expect(
      (screen.getByLabelText('注入 top-k') as HTMLInputElement).value,
    ).toBe('1')

    fireEvent.change(screen.getByLabelText('最低召回分'), {
      target: { value: '1.5' },
    })
    expect(
      (screen.getByLabelText('最低召回分') as HTMLInputElement).value,
    ).toBe('1')
  })

  it('reports an error when every scope is disabled', () => {
    render(<Harness />)

    for (const label of ['用户', '项目', '工作区', '本地']) {
      fireEvent.click(screen.getByLabelText(label))
    }

    expect(screen.getByRole('alert').textContent).toContain(
      '至少启用一个记忆作用域。',
    )
  })

  it('saves the policy through settings_save from the memory page', async () => {
    const api = makeSettingsApi()
    render(<SettingsPanel open onClose={() => {}} api={api} />)

    fireEvent.click(
      await screen.findByRole('button', { name: '记忆' }),
    )
    fireEvent.change(await screen.findByLabelText('自动抽取'), {
      target: { value: 'auto' },
    })
    fireEvent.click(screen.getByRole('button', { name: '保存设置' }))

    await waitFor(() => {
      expect(api.save).toHaveBeenCalledTimes(1)
    })
    const saved = vi.mocked(api.save).mock.calls[0]?.[0]
    expect(saved?.memory_policy.auto_extract).toBe('auto')
    expect(saved?.memory_policy.scopes_enabled).toEqual([
      'user',
      'project',
      'workspace',
      'local',
    ])
  })
})
