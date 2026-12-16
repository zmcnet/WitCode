import { useCallback, useEffect, useRef, useState, useSyncExternalStore } from 'react'
import {
  Archive,
  ArrowLeft,
  BarChart3,
  Bot,
  Boxes,
  Brain,
  Cable,
  ChevronRight,
  FolderKanban,
  GitBranch,
  Globe,
  KeyRound,
  Keyboard,
  LoaderCircle,
  Monitor,
  Palette,
  Puzzle,
  RefreshCw,
  Save,
  Share2,
  ShieldCheck,
  SlidersHorizontal,
  Smartphone,
  Sparkles,
  SquareTerminal,
  Webhook,
  X,
  type LucideIcon,
} from 'lucide-react'
import { cn } from '@/components/lib/utils'
import { Button } from '@/components/ui/button'
import {
  isPricingConfigured,
  type PricingConfig,
  type ProviderConfig,
  type ProviderTestResult,
  type Settings,
  type SettingsView,
} from './types'
import {
  createSettingsApi,
  settingsErrorMessage,
  type SettingsApi,
} from './api'
import { AppearanceSection } from './AppearanceSection'
import { BehaviorSection } from './BehaviorSection'
import { McpServersSection } from './McpServersSection'
import { MemorySettingsSection } from './MemorySettingsSection'
import { PlaceholderSection } from './PlaceholderSection'
import { ProjectsSection } from './ProjectsSection'
import { ProvidersSection } from './ProvidersSection'
import { RegularSection } from './RegularSection'
import { SecretsSection } from './SecretsSection'
import { ShareSection } from './ShareSection'
import { ShortcutsSection } from './ShortcutsSection'
import { UsageSection } from './UsageSection'
import {
  createShareApi,
  readActiveSessionId,
  type ShareApi,
} from './share'
import { SettingsBanner } from './SettingsUi'
import { SettingsSearch } from './SettingsSearch'
import {
  THEME_CHANGED_EVENT,
  THEME_STORAGE_KEY,
  applyTheme,
  commitTheme,
  readStoredTheme,
  type ThemeChoice,
} from './theme'
import {
  cloneSettings,
  findProvider,
  nextProvider,
} from './values'
import {
  createMcpApi,
  type McpApi,
} from './mcpApi'
import {
  createSettingsSessionDataApi,
  type SettingsSessionDataApi,
} from './sessionDataApi'
import { PluginPanel } from '../plugins/PluginPanel'
import { createPluginApi, type PluginApi } from '../plugins/api'
import { memoryPolicyError } from '../memory/types'
import './settings.css'

interface SettingsPanelProps {
  open: boolean
  onClose: () => void
  /** Injectable for component tests; defaults to the Tauri/mock adapter. */
  api?: SettingsApi
  /** Called after the host accepted a settings save (shell refreshes labels). */
  onSaved?: () => void
  /** Injectable share adapter for tests; defaults to the Tauri/mock adapter. */
  shareApi?: ShareApi
  /**
   * Active session override. When omitted the panel reads the shell's
   * persisted active-session id (`witcode.session.active`).
   */
  sessionId?: string | null
  /** Injectable plugin adapter for the embedded plugin page. */
  pluginApi?: PluginApi
  /** Injectable MCP adapter for the server management page. */
  mcpApi?: McpApi
  /** Injectable session adapter for usage/project pages. */
  sessionDataApi?: SettingsSessionDataApi
}

type SettingsTab =
  | 'general'
  | 'appearance'
  | 'model'
  | 'secrets'
  | 'browser'
  | 'computer'
  | 'remote'
  | 'shortcuts'
  | 'behavior'
  | 'memory'
  | 'subagents'
  | 'plugins'
  | 'mcp'
  | 'skills'
  | 'commands'
  | 'hooks'
  | 'dataSync'
  | 'usage'
  | 'projects'
  | 'worktrees'
  | 'archive'
  | 'share'

type SettingsGroup = 'basics' | 'agent' | 'data'

/** ZCode-style Lucide glyphs for the grouped navigation rail. */
const NAV_ICONS: Record<SettingsTab, LucideIcon> = {
  general: SlidersHorizontal,
  appearance: Palette,
  model: Boxes,
  secrets: KeyRound,
  browser: Globe,
  computer: Monitor,
  remote: Smartphone,
  shortcuts: Keyboard,
  behavior: ShieldCheck,
  memory: Brain,
  subagents: Bot,
  plugins: Puzzle,
  mcp: Cable,
  skills: Sparkles,
  commands: SquareTerminal,
  hooks: Webhook,
  dataSync: RefreshCw,
  usage: BarChart3,
  projects: FolderKanban,
  worktrees: GitBranch,
  archive: Archive,
  share: Share2,
}

const SETTINGS_GROUPS: ReadonlyArray<{ id: SettingsGroup; label: string }> = [
  { id: 'basics', label: '基础设置' },
  { id: 'agent', label: 'Agent 能力' },
  { id: 'data', label: '数据与统计' },
]

const TABS: readonly {
  id: SettingsTab
  label: string
  hint: string
  title: string
  description: string
  group: SettingsGroup
  keywords: readonly string[]
  subpage?: boolean
  parentLabel?: string
}[] = [
  {
    id: 'general',
    label: '常规',
    hint: '工作区 · 预算 · 步数',
    title: '常规',
    description: '工作区根目录、会话预算、每 turn 最大步数与 system prompt。',
    group: 'basics',
    keywords: ['工作区', '目录', '预算', '步数', '提示词', 'system prompt', 'general'],
  },
  {
    id: 'appearance',
    label: '外观',
    hint: '主题',
    title: '外观',
    description: '跟随系统、深色或浅色工作台。主题只影响本机界面。',
    group: 'basics',
    keywords: ['主题', '外观', '深色', '浅色', '跟随系统', 'theme', 'appearance'],
  },
  {
    id: 'model',
    label: '模型设置',
    hint: 'Providers · 计价 · embedding',
    title: '模型设置',
    description: '模型服务地址、上下文窗口、超时与计价；embedding 模型按 Provider 配置。',
    group: 'basics',
    keywords: ['provider', '模型', '供应商', 'base_url', '上下文', '超时', '计价', 'embedding', 'token'],
  },
  {
    id: 'secrets',
    label: '密钥库',
    hint: '主密码与 API key',
    title: '密钥库',
    description: '主密码只在本地参与派生；API key 加密保存，不回显。',
    group: 'basics',
    keywords: ['密钥', 'key', 'api key', '主密码', '解锁', '加密', 'secrets'],
    subpage: true,
    parentLabel: '模型设置',
  },
  {
    id: 'browser',
    label: '浏览器控制',
    hint: '尚未实现',
    title: '浏览器控制',
    description: '该能力尚未实现（P15+ 浏览器插件）。',
    group: 'basics',
    keywords: ['浏览器', 'browser', '页面', '控制'],
  },
  {
    id: 'computer',
    label: '电脑控制',
    hint: '尚未实现',
    title: '电脑控制',
    description: '该能力尚未实现。',
    group: 'basics',
    keywords: ['电脑', 'desktop', 'computer', '鼠标', '键盘'],
  },
  {
    id: 'remote',
    label: '远程设备',
    hint: '尚未实现',
    title: '远程设备',
    description: '该能力尚未实现。',
    group: 'basics',
    keywords: ['远程', '设备', 'remote', 'device'],
  },
  {
    id: 'shortcuts',
    label: '键盘快捷键',
    hint: '当前已实现',
    title: '键盘快捷键',
    description: '当前已实现的窗口、输入与设置搜索快捷键。',
    group: 'basics',
    keywords: ['快捷键', 'shortcut', '键盘', 'keyboard', 'ctrl', 'cmd'],
  },
  {
    id: 'behavior',
    label: '行为与工具',
    hint: '只读策略',
    title: '行为与工具',
    description: '当前审批模式、沙箱与 max steps；在 Profile / 宿主设置中配置。',
    group: 'agent',
    keywords: ['审批', '沙箱', '行为', '工具', 'profile', 'behavior', 'sandbox'],
  },
  {
    id: 'memory',
    label: '记忆',
    hint: '抽取 · 审核 · 作用域',
    title: '记忆',
    description: '自动抽取、审核、注入 top-k、最低分、作用域与 Incognito 默认值。',
    group: 'agent',
    keywords: ['记忆', 'memory', '抽取', '审核', 'top-k', '作用域', 'incognito'],
  },
  {
    id: 'subagents',
    label: '子智能体',
    hint: '尚未实现',
    title: '子智能体',
    description: '该能力尚未实现。',
    group: 'agent',
    keywords: ['子智能体', 'subagent', 'agent'],
  },
  {
    id: 'plugins',
    label: '插件',
    hint: '安装 · 信任 · 授权',
    title: '插件',
    description: '复用现有插件页：安装、信任、授权、启停、更新与签名校验。',
    group: 'agent',
    keywords: ['插件', 'plugin', '信任', '签名', '授权', '安装'],
  },
  {
    id: 'mcp',
    label: 'MCP 服务器',
    hint: '列表 · 安装 · 确认 · 移除',
    title: 'MCP 服务器',
    description:
      '读取 mcp_list，展示 transport 与状态；支持添加声明、确认授权与二次确认移除。',
    group: 'agent',
    keywords: ['mcp', '服务器', 'server', 'transport', '工具'],
  },
  {
    id: 'skills',
    label: '技能',
    hint: '尚未实现',
    title: '技能',
    description: '该能力尚未实现。',
    group: 'agent',
    keywords: ['技能', 'skill', 'skills'],
  },
  {
    id: 'commands',
    label: '命令',
    hint: '尚未实现',
    title: '命令',
    description: '该能力尚未实现。',
    group: 'agent',
    keywords: ['命令', 'command', 'slash'],
  },
  {
    id: 'hooks',
    label: '钩子',
    hint: '尚未实现',
    title: '钩子',
    description: '该能力尚未实现。',
    group: 'agent',
    keywords: ['钩子', 'hook', 'hooks'],
  },
  {
    id: 'dataSync',
    label: '数据同步',
    hint: '尚未实现',
    title: '数据同步',
    description: '该能力尚未实现。',
    group: 'data',
    keywords: ['数据同步', 'sync', '备份'],
  },
  {
    id: 'usage',
    label: '使用统计',
    hint: '当前会话 token 与成本',
    title: '使用统计',
    description: '读取当前 active session 的 session_usage：token、成本与轮次。',
    group: 'data',
    keywords: ['使用统计', 'usage', 'token', '成本', 'cost', '轮次'],
  },
  {
    id: 'projects',
    label: '项目管理',
    hint: '工作区与会话',
    title: '项目管理',
    description: '工作区根目录、会话数量与当前会话；不包含 Worktree 管理。',
    group: 'data',
    keywords: ['项目', '工作区', '会话', 'project', 'workspace'],
  },
  {
    id: 'worktrees',
    label: 'Worktrees',
    hint: '尚未实现',
    title: 'Worktrees',
    description: '该能力尚未实现。',
    group: 'data',
    keywords: ['worktree', 'worktrees', '分支'],
  },
  {
    id: 'archive',
    label: '归档管理',
    hint: '尚未实现',
    title: '归档管理',
    description: '该能力尚未实现。',
    group: 'data',
    keywords: ['归档', 'archive', '恢复'],
  },
  {
    id: 'share',
    label: '分享管理',
    hint: '本机只读 Web 链接',
    title: 'Web 只读分享',
    description: '把当前会话以只读页面分享到本机浏览器；Web 端不能发起执行。',
    group: 'data',
    keywords: ['分享', '分享管理', 'web', '只读', '链接', 'share', 'token'],
  },
]

const SETTINGS_EXIT_MS = 160

/** Pages whose draft fields are persisted by the header save action. */
const SAVE_TABS: ReadonlySet<SettingsTab> = new Set<SettingsTab>([
  'general',
  'model',
  'secrets',
  'memory',
])

/** Subscribes to the shared theme preference (same tab + other tabs). */
function subscribeThemeChoice(onStoreChange: () => void): () => void {
  if (typeof window === 'undefined') return () => {}
  const onStorage = (event: StorageEvent): void => {
    if (event.key === THEME_STORAGE_KEY) onStoreChange()
  }
  const onChanged = (): void => onStoreChange()
  window.addEventListener('storage', onStorage)
  window.addEventListener(THEME_CHANGED_EVENT, onChanged)
  return () => {
    window.removeEventListener('storage', onStorage)
    window.removeEventListener(THEME_CHANGED_EVENT, onChanged)
  }
}

function serverTheme(): ThemeChoice {
  return 'system'
}

export function SettingsPanel({
  open,
  onClose,
  api,
  onSaved,
  shareApi,
  sessionId,
  pluginApi,
  mcpApi,
  sessionDataApi,
}: SettingsPanelProps) {
  const [settingsApi] = useState<SettingsApi>(() => api ?? createSettingsApi())
  const [share] = useState<ShareApi>(() => shareApi ?? createShareApi())
  const [plugins] = useState<PluginApi>(() => pluginApi ?? createPluginApi())
  const [mcp] = useState<McpApi>(() => mcpApi ?? createMcpApi())
  const [sessionData] = useState<SettingsSessionDataApi>(
    () => sessionDataApi ?? createSettingsSessionDataApi(),
  )
  const [tab, setTab] = useState<SettingsTab>('general')
  const navRef = useRef<HTMLElement | null>(null)
  const [visible, setVisible] = useState(open)
  const closing = !open && visible
  const theme = useSyncExternalStore<ThemeChoice>(
    subscribeThemeChoice,
    readStoredTheme,
    serverTheme,
  )
  const [view, setView] = useState<SettingsView | null>(null)
  const [draft, setDraft] = useState<Settings | null>(null)
  const [selectedId, setSelectedId] = useState<string | null>(null)
  const [password, setPassword] = useState('')
  const [confirmPassword, setConfirmPassword] = useState('')
  const [apiKey, setApiKey] = useState('')
  const [busy, setBusy] = useState<string | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [notice, setNotice] = useState<string | null>(null)
  const [testResult, setTestResult] = useState<ProviderTestResult | null>(null)
  const [testHint, setTestHint] = useState<string | null>(null)
  const [refreshToken, setRefreshToken] = useState(0)

  const handleClose = useCallback(() => {
    // Both the button and Escape clear transient banners so reopening the
    // overlay starts from a clean state; saved settings stay persisted.
    setError(null)
    setNotice(null)
    onClose()
  }, [onClose])

  // Keep the overlay mounted for one short exit animation; the shell only flips
  // `open`, so the panel owns the fade/slide on both sides.
  useEffect(() => {
    if (open) {
      if (visible) return
      const timer = window.setTimeout(() => setVisible(true), 0)
      return () => window.clearTimeout(timer)
    }
    if (!visible) return
    const timer = window.setTimeout(() => setVisible(false), SETTINGS_EXIT_MS)
    return () => window.clearTimeout(timer)
  }, [open, visible])

  useEffect(() => {
    if (!open) return
    const active = navRef.current?.querySelector<HTMLElement>(
      '.settings-nav-item.is-active',
    )
    active?.scrollIntoView?.({ block: 'nearest' })
  }, [tab, open])

  // Keep the document theme in sync while the overlay is visible. App re-reads
  // the stored preference when the overlay closes.
  useEffect(() => {
    if (!open) return
    applyTheme(theme)
  }, [open, theme])

  // Esc closes the overlay. Listener lives on document so it works regardless
  // of which control inside the paged panel has focus.
  useEffect(() => {
    if (!open) return
    const handleKeyDown = (event: KeyboardEvent) => {
      if (event.key !== 'Escape') return
      handleClose()
    }
    document.addEventListener('keydown', handleKeyDown)
    return () => document.removeEventListener('keydown', handleKeyDown)
  }, [open, handleClose])

  useEffect(() => {
    if (!open) return
    let cancelled = false
    void settingsApi
      .get()
      .then((next) => {
        if (cancelled) return
        setView(next)
        setDraft(cloneSettings(next.settings))
        setSelectedId((previous) => {
          const exists = next.settings.providers.some(
            (provider) => provider.id === previous,
          )
          if (exists) return previous
          return (
            next.settings.active_provider ??
            next.settings.providers[0]?.id ??
            null
          )
        })
        setApiKey('')
        setTestResult(null)
        setTestHint(null)
      })
      .catch((err: unknown) => {
        if (!cancelled) setError(settingsErrorMessage(err))
      })
      .finally(() => {
        if (!cancelled) setBusy(null)
      })
    return () => {
      cancelled = true
    }
  }, [open, settingsApi, refreshToken])

  const refresh = useCallback(() => {
    setRefreshToken((token) => token + 1)
  }, [])

  const changeTheme = (next: ThemeChoice) => {
    // commitTheme dispatches THEME_CHANGED_EVENT; the external store
    // subscription above re-renders with the new selection.
    commitTheme(next)
  }

  if (!open && !visible) return null

  const selected = findProvider(draft, selectedId)
  const activeProvider = findProvider(draft, draft?.active_provider ?? null)
  const budgetNeedsPricing =
    draft !== null &&
    draft.session_budget_usd !== null &&
    activeProvider !== null &&
    !isPricingConfigured(activeProvider.pricing)
  const configured = new Set(view?.configuredProviders ?? [])
  const secrets = view?.secrets ?? { initialized: false, unlocked: false }
  const shareSessionId =
    sessionId !== undefined ? sessionId : readActiveSessionId()

  const updateSettings = (patch: Partial<Settings>) => {
    setDraft((current) => (current === null ? current : { ...current, ...patch }))
  }

  const updateProvider = (id: string, patch: Partial<ProviderConfig>) => {
    setDraft((current) => {
      if (current === null) return current
      return {
        ...current,
        providers: current.providers.map((provider) =>
          provider.id === id ? { ...provider, ...patch } : provider,
        ),
      }
    })
  }

  const updatePricing = (id: string, patch: Partial<PricingConfig>) => {
    setDraft((current) => {
      if (current === null) return current
      return {
        ...current,
        providers: current.providers.map((provider) =>
          provider.id === id
            ? { ...provider, pricing: { ...provider.pricing, ...patch } }
            : provider,
        ),
      }
    })
  }

  const renameProvider = (oldId: string, newId: string) => {
    setDraft((current) => {
      if (current === null) return current
      const active =
        current.active_provider === oldId ? newId : current.active_provider
      return {
        ...current,
        active_provider: active,
        providers: current.providers.map((provider) =>
          provider.id === oldId ? { ...provider, id: newId } : provider,
        ),
      }
    })
    setSelectedId((current) => (current === oldId ? newId : current))
  }

  const selectProvider = (id: string) => {
    setSelectedId(id)
    setTestResult(null)
    setTestHint(null)
  }

  const addProvider = () => {
    if (draft === null) return
    const provider = nextProvider(draft.providers)
    updateSettings({
      providers: [...draft.providers, provider],
      active_provider: draft.active_provider ?? provider.id,
    })
    selectProvider(provider.id)
  }

  const removeProvider = (id: string) => {
    if (draft === null) return
    const providers = draft.providers.filter((provider) => provider.id !== id)
    setDraft({
      ...draft,
      providers,
      active_provider:
        draft.active_provider === id ? null : draft.active_provider,
    })
    setSelectedId((current) => {
      if (current !== id) return current
      return providers[0]?.id ?? null
    })
    setTestResult(null)
  }

  /** Saves the current draft; returns true only when the host accepted it. */
  const persist = async (showNotice: boolean): Promise<boolean> => {
    if (draft === null) return false
    const policyError = memoryPolicyError(draft.memory_policy)
    if (policyError !== null) {
      setError(`记忆策略无效：${policyError}`)
      return false
    }
    const ids = new Set<string>()
    for (const provider of draft.providers) {
      const id = provider.id.trim()
      if (!/^[a-z0-9-]{1,40}$/.test(id)) {
        setError(`Provider id 非法：${provider.id || '（空）'}（仅允许小写字母、数字与连字符，最长 40）`)
        return false
      }
      if (ids.has(id)) {
        setError(`Provider id 重复：${id}`)
        return false
      }
      ids.add(id)
      if (!/^https?:\/\//i.test(provider.base_url.trim())) {
        setError(`Provider ${id} 的 base_url 必须是 http(s) 地址`)
        return false
      }
      if (provider.model.trim().length === 0) {
        setError(`Provider ${id} 的 model 不能为空`)
        return false
      }
      if (
        provider.max_input_tokens > provider.context_window ||
        provider.max_output_tokens > provider.context_window
      ) {
        setError(`Provider ${id} 的 max_input/max_output 不能超过 context_window`)
        return false
      }
      const { pricing } = provider
      const prices = [
        pricing.input_per_mtok,
        pricing.cached_input_per_mtok,
        pricing.cache_write_per_mtok,
        pricing.output_per_mtok,
      ]
      if (prices.some((price) => !Number.isFinite(price) || price < 0)) {
        setError(`Provider ${id} 的单价必须是非负数`)
        return false
      }
      if (!/^[A-Z]{3}$/.test(pricing.currency.trim())) {
        setError(`Provider ${id} 的币种必须是 3 个大写字母（如 USD）`)
        return false
      }
      if (pricing.version.trim().length === 0) {
        setError(`Provider ${id} 的计价版本不能为空`)
        return false
      }
    }
    if (draft.active_provider !== null && !ids.has(draft.active_provider)) {
      setError('active provider 不在 provider 列表中')
      return false
    }

    setError(null)
    try {
      await settingsApi.save(draft)
      if (showNotice) setNotice('设置已保存')
      return true
    } catch (err) {
      setError(`保存失败：${settingsErrorMessage(err)}`)
      return false
    }
  }

  /** Save button path: owns the busy flag for the whole save operation. */
  const saveSettings = async () => {
    if (busy !== null || draft === null) return
    setBusy('save')
    try {
      if (await persist(true)) {
        refresh()
        onSaved?.()
      }
    } finally {
      setBusy(null)
    }
  }

  const testConnection = async () => {
    if (selected === null || busy !== null) return
    setBusy('test')
    setTestResult(null)
    setTestHint(null)
    setError(null)
    try {
      // `persist` handles its own validation/save errors and returns false;
      // it is inside this try so an unexpected rejection cannot escape the
      // click handler and leave the button visually inert.
      const saved = await persist(false)
      if (!saved) {
        setTestHint('保存失败，未执行连接测试；请查看上方错误。')
        return
      }
      const result = await settingsApi.testProvider(selected.id)
      setTestResult(result)
      // Do not refresh the whole view here: the save above already persisted
      // the draft, and the reload effect intentionally clears testResult. A
      // refresh would race the result render and make the success message
      // disappear (observed as a flaky UI test).
    } catch (err) {
      setTestHint(`测试连接失败：${settingsErrorMessage(err)}`)
    } finally {
      setBusy(null)
    }
  }

  const initializeSecrets = async () => {
    if (password.length < 8) {
      setError('主密码至少 8 个字符')
      return
    }
    if (password !== confirmPassword) {
      setError('两次输入的主密码不一致')
      return
    }
    setBusy('secrets')
    setError(null)
    try {
      await settingsApi.initialize(password)
      setPassword('')
      setConfirmPassword('')
      setNotice('密钥库已初始化并解锁')
      refresh()
    } catch (err) {
      setError(`初始化失败：${settingsErrorMessage(err)}`)
    } finally {
      setBusy(null)
    }
  }

  const unlockSecrets = async () => {
    if (password.length === 0) {
      setError('请输入主密码')
      return
    }
    setBusy('secrets')
    setError(null)
    try {
      await settingsApi.unlock(password)
      setPassword('')
      setNotice('密钥库已解锁')
      refresh()
    } catch (err) {
      setError(`解锁失败：${settingsErrorMessage(err)}`)
    } finally {
      setBusy(null)
    }
  }

  const lockSecrets = async () => {
    setBusy('secrets')
    setError(null)
    try {
      await settingsApi.lock()
      setNotice('密钥库已锁定；运行中的会话已停止')
      refresh()
    } catch (err) {
      setError(`锁定失败：${settingsErrorMessage(err)}`)
    } finally {
      setBusy(null)
    }
  }

  const storeApiKey = async () => {
    if (selected === null) return
    if (apiKey.trim().length === 0) {
      setError('API key 不能为空')
      return
    }
    setBusy('key')
    setError(null)
    try {
      await settingsApi.setApiKey(selected.id, apiKey.trim())
      setApiKey('')
      setNotice(`已保存 ${selected.id} 的 API key（不会回显）`)
      refresh()
    } catch (err) {
      setError(`保存 API key 失败：${settingsErrorMessage(err)}`)
    } finally {
      setBusy(null)
    }
  }

  const clearApiKey = async () => {
    if (selected === null) return
    setBusy('key')
    setError(null)
    try {
      await settingsApi.clearApiKey(selected.id)
      setNotice(`已清除 ${selected.id} 的 API key`)
      refresh()
    } catch (err) {
      setError(`清除 API key 失败：${settingsErrorMessage(err)}`)
    } finally {
      setBusy(null)
    }
  }

  const busyLabel = busy === null ? null : '处理中…'
  const activePage = TABS.find((item) => item.id === tab)
  const activeTitle = activePage?.title ?? '设置'
  const activeDescription = activePage?.description ?? ''
  const searchItems = TABS.map((item) => ({
    ...item,
    groupLabel:
      SETTINGS_GROUPS.find((group) => group.id === item.group)?.label ?? '',
  }))

  return (
    <div
      className={cn(
        'settings-overlay bg-background text-foreground',
        closing && 'is-closing',
      )}
      role="presentation"
      aria-hidden={!open || undefined}
      data-state={open ? 'open' : 'closed'}
      inert={!open || undefined}
    >
      <div
        className="settings-shell grid h-full min-h-0 w-full grid-cols-[68px_minmax(0,1fr)] grid-rows-[minmax(0,1fr)] lg:grid-cols-[268px_minmax(0,1fr)] max-[760px]:grid-cols-[60px_minmax(0,1fr)]"
        role="dialog"
        aria-modal="true"
        aria-labelledby="settings-title"
      >
        <aside className="settings-sidebar flex min-h-0 min-w-0 flex-col border-r border-border/50 bg-sidebar">
          <div
            className="h-12 shrink-0 [app-region:drag]"
            aria-hidden="true"
          />

          <div className="px-2 pb-2 pt-2">
            <Button
              type="button"
              variant="ghost"
              size="lg"
              className="settings-back m-1 w-[calc(100%-0.5rem)] justify-start gap-2 rounded-xl bg-surface px-1.5 text-remote-foreground-muted hover:bg-surface-hover hover:text-foreground max-lg:mx-auto max-lg:size-10 max-lg:justify-center max-lg:px-0"
              onClick={handleClose}
              aria-label="返回工作区"
              title="返回工作区"
            >
              <ArrowLeft className="size-4" aria-hidden="true" />
              <span className="settings-back-label max-lg:sr-only">
                返回工作区
              </span>
            </Button>
          </div>

          <SettingsSearch
            key={tab}
            items={searchItems}
            onSelect={(id) => setTab(id)}
          />

          <nav
            ref={navRef}
            className="settings-nav flex flex-1 flex-col gap-4 overflow-y-auto px-2 pb-3 max-lg:gap-2"
            aria-label="设置分页"
          >
            {SETTINGS_GROUPS.map((group, groupIndex) => (
              <div
                key={group.id}
                className={cn(
                  'flex flex-col gap-1',
                  groupIndex > 0 &&
                    'max-lg:border-t max-lg:border-border max-lg:pt-3',
                )}
                role="group"
                aria-labelledby={`settings-group-${group.id}`}
              >
                <span
                  id={`settings-group-${group.id}`}
                  className="settings-nav-group-label block px-2.5 pb-1 text-ui-sm font-medium text-foreground-subtlest max-lg:sr-only"
                >
                  {group.label}
                </span>
                {TABS.filter((item) => item.group === group.id).map((item) => {
                  const isActive = tab === item.id
                  const Icon = NAV_ICONS[item.id]
                  return (
                    <button
                      key={item.id}
                      type="button"
                      className={cn(
                        'settings-nav-item flex h-8 w-full items-center gap-2 rounded-xl px-2.5 text-left transition-colors outline-none focus-visible:ring-2 focus-visible:ring-input-border-focused/40',
                        'max-lg:mx-auto max-lg:size-10 max-lg:justify-center max-lg:px-0',
                        'max-[760px]:size-9',
                        isActive
                          ? 'is-active bg-selected text-foreground'
                          : 'text-foreground-subtle hover:bg-hover hover:text-foreground',
                        item.subpage && 'is-subpage',
                      )}
                      aria-label={item.label}
                      title={item.label}
                      aria-current={isActive ? 'page' : undefined}
                      onClick={() => setTab(item.id)}
                    >
                      <span
                        className="settings-nav-icon flex size-4 shrink-0 items-center justify-center"
                        aria-hidden="true"
                      >
                        <Icon className="size-4" />
                      </span>
                      <span className="settings-nav-text flex min-w-0 flex-1 flex-col max-lg:sr-only">
                        <span className="settings-nav-label truncate text-ui-base leading-5">
                          {item.label}
                        </span>
                        <span className="settings-nav-hint hidden">
                          {item.hint}
                        </span>
                      </span>
                    </button>
                  )
                })}
              </div>
            ))}
          </nav>

          <div className="settings-sidebar-foot mt-auto flex shrink-0 flex-col gap-1.5 border-t border-border/50 px-4 py-3 max-lg:hidden">
            <span
              className={cn(
                'settings-mode-chip inline-flex w-fit items-center rounded-md border px-2 py-0.5 text-ui-xs font-medium',
                settingsApi.mode === 'mock'
                  ? 'is-mock border-warning/40 bg-warning-surface text-warning-surface-foreground'
                  : 'border-border bg-surface text-foreground-subtle',
              )}
            >
              {settingsApi.mode === 'mock' ? 'Mock 模式' : '本机模式'}
            </span>
            <span className="settings-foot-note text-ui-xs text-foreground-subtlest">
              设置只保存在本机
            </span>
          </div>
        </aside>

        <div
          className="settings-main flex min-h-0 min-w-0 flex-col bg-background"
          data-active-tab={tab}
        >
          <header className="settings-content-head shrink-0 border-b border-border/50 bg-background">
            <div className="flex h-12 shrink-0 items-center [app-region:drag]">
              <nav
                aria-label="当前位置"
                className="settings-crumb pointer-events-none flex h-full min-w-0 items-center gap-1 overflow-hidden px-4 text-ui-base text-foreground-subtle lg:px-8"
              >
                <span className="truncate">设置</span>
                <ChevronRight
                  className="size-3.5 shrink-0 text-foreground-subtlest"
                  aria-hidden="true"
                />
                {activePage?.parentLabel !== undefined && (
                  <>
                    <span className="truncate">{activePage.parentLabel}</span>
                    <ChevronRight
                      className="size-3.5 shrink-0 text-foreground-subtlest"
                      aria-hidden="true"
                    />
                  </>
                )}
                <span
                  aria-current="page"
                  className="truncate px-1 text-foreground"
                >
                  {activeTitle}
                </span>
              </nav>
            </div>

            <div className="mx-auto flex w-full max-w-4xl flex-col gap-4 px-4 pb-5 lg:flex-row lg:items-start lg:justify-between lg:px-8">
              <div className="settings-content-heading flex min-w-0 flex-col gap-1.5">
                <h1
                  id="settings-title"
                  className="settings-content-title text-ui-settings-title font-semibold tracking-tight text-foreground lg:text-ui-settings-title-lg"
                >
                  {activeTitle}
                </h1>
                <p className="settings-content-desc text-ui-base leading-6 text-foreground-subtle">
                  {activeDescription}
                </p>
              </div>

              <div className="settings-header-actions flex shrink-0 flex-wrap items-center justify-end gap-2 [app-region:no-drag]">
                {busyLabel && (
                  <span
                    className="settings-busy inline-flex items-center gap-1.5 text-ui-sm text-warning"
                    role="status"
                  >
                    <LoaderCircle
                      className="size-3.5 animate-spin"
                      aria-hidden="true"
                    />
                    {busyLabel}
                  </span>
                )}
                <Button
                  type="button"
                  size="lg"
                  onClick={() => void saveSettings()}
                  disabled={
                    busy !== null || draft === null || !SAVE_TABS.has(tab)
                  }
                  title={
                    SAVE_TABS.has(tab)
                      ? undefined
                      : '当前分页没有需要保存的设置'
                  }
                >
                  <Save className="size-4" aria-hidden="true" />
                  保存设置
                </Button>
                <Button
                  type="button"
                  variant="outline"
                  size="lg"
                  onClick={handleClose}
                  aria-label="关闭设置"
                >
                  <X className="size-4" aria-hidden="true" />
                  关闭设置
                </Button>
              </div>
            </div>
          </header>

          <div className="settings-content min-h-0 min-w-0 flex-1 overflow-y-auto [scrollbar-gutter:stable]">
            <div className="settings-content-inner mx-auto flex w-full max-w-4xl flex-col gap-6 px-4 pb-12 pt-6 lg:px-8">
              {settingsApi.mode === 'mock' && (
                <SettingsBanner tone="warning" className="settings-banner-mock">
                  <span className="min-w-0">
                    Mock 模式：设置与密钥只保存在内存，不会写入磁盘，也不会调用模型。
                  </span>
                </SettingsBanner>
              )}

              {error && (
                <SettingsBanner
                  tone="destructive"
                  role="alert"
                  className="settings-banner-error"
                >
                  <span className="min-w-0">{error}</span>
                </SettingsBanner>
              )}
              {notice && (
                <SettingsBanner
                  tone="success"
                  role="status"
                  className="settings-banner-ok"
                >
                  <span className="min-w-0">{notice}</span>
                </SettingsBanner>
              )}

              {tab === 'general' && (
                <RegularSection
                  draft={draft}
                  budgetNeedsPricing={budgetNeedsPricing}
                  activeProvider={activeProvider}
                  updateSettings={updateSettings}
                />
              )}

              {tab === 'appearance' && (
                <AppearanceSection
                  theme={theme}
                  onThemeChange={changeTheme}
                />
              )}

              {tab === 'model' && (
                <ProvidersSection
                  draft={draft}
                  selectedId={selectedId}
                  selected={selected}
                  configured={configured}
                  busy={busy}
                  testResult={testResult}
                  testHint={testHint}
                  onSelect={selectProvider}
                  onAdd={addProvider}
                  onRemove={removeProvider}
                  onRename={renameProvider}
                  onUpdate={updateProvider}
                  onUpdatePricing={updatePricing}
                  onUpdateSettings={updateSettings}
                  onTest={() => void testConnection()}
                />
              )}

              {tab === 'secrets' && (
                <SecretsSection
                  loading={view === null}
                  secrets={secrets}
                  providers={draft?.providers ?? []}
                  selectedId={selectedId}
                  selected={selected}
                  configured={configured}
                  password={password}
                  confirmPassword={confirmPassword}
                  apiKey={apiKey}
                  busy={busy}
                  onPasswordChange={setPassword}
                  onConfirmPasswordChange={setConfirmPassword}
                  onApiKeyChange={setApiKey}
                  onSelectProvider={selectProvider}
                  onInitialize={() => void initializeSecrets()}
                  onUnlock={() => void unlockSecrets()}
                  onLock={() => void lockSecrets()}
                  onStoreKey={() => void storeApiKey()}
                  onClearKey={() => void clearApiKey()}
                />
              )}

              {tab === 'browser' && (
                <PlaceholderSection
                  title="浏览器控制"
                  hint="该能力尚未实现（P15+ 浏览器插件）。"
                />
              )}
              {tab === 'computer' && (
                <PlaceholderSection
                  title="电脑控制"
                  hint="该能力尚未实现。"
                />
              )}
              {tab === 'remote' && (
                <PlaceholderSection
                  title="远程设备"
                  hint="该能力尚未实现。"
                />
              )}
              {tab === 'shortcuts' && <ShortcutsSection />}

              {tab === 'behavior' && <BehaviorSection draft={draft} />}
              {tab === 'memory' && (
                <MemorySettingsSection
                  draft={draft}
                  updateSettings={updateSettings}
                />
              )}
              {tab === 'subagents' && (
                <PlaceholderSection
                  title="子智能体"
                  hint="该能力尚未实现。"
                />
              )}
              {tab === 'plugins' && (
                <div className="settings-embedded-panel flex min-w-0 flex-col gap-6">
                  <PluginPanel api={plugins} />
                </div>
              )}
              {tab === 'mcp' && <McpServersSection api={mcp} />}
              {tab === 'skills' && (
                <PlaceholderSection title="技能" hint="该能力尚未实现。" />
              )}
              {tab === 'commands' && (
                <PlaceholderSection title="命令" hint="该能力尚未实现。" />
              )}
              {tab === 'hooks' && (
                <PlaceholderSection title="钩子" hint="该能力尚未实现。" />
              )}

              {tab === 'dataSync' && (
                <PlaceholderSection
                  title="数据同步"
                  hint="该能力尚未实现。"
                />
              )}
              {tab === 'usage' && <UsageSection api={sessionData} />}
              {tab === 'projects' && (
                <ProjectsSection
                  api={sessionData}
                  workspaceRoot={draft?.workspace_root ?? null}
                />
              )}
              {tab === 'worktrees' && (
                <PlaceholderSection title="Worktrees" hint="该能力尚未实现。" />
              )}
              {tab === 'archive' && (
                <PlaceholderSection
                  title="归档管理"
                  hint="该能力尚未实现。"
                />
              )}
              {tab === 'share' && (
                <ShareSection api={share} sessionId={shareSessionId} />
              )}
            </div>
          </div>
        </div>
      </div>
    </div>
  )
}
