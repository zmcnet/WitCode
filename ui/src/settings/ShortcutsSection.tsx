import { Kbd } from '@/components/ui/kbd'
import {
  SettingsGroupCard,
  SettingsGroupHeading,
  SettingsPage,
} from './SettingsUi'

const SHORTCUTS: ReadonlyArray<{
  keys: readonly string[]
  label: string
  detail: string
}> = [
  {
    keys: ['Ctrl/Cmd', 'B'],
    label: '折叠 / 展开左侧会话栏',
    detail: '在输入框之外按下即可切换。',
  },
  {
    keys: ['Ctrl/Cmd', 'Shift', 'B'],
    label: '折叠 / 展开右侧详情面板',
    detail: '与侧栏快捷键共用 B，按住 Shift 指向右侧面板。',
  },
  {
    keys: ['Esc'],
    label: '关闭浮层 / 取消运行中的会话',
    detail: '设置页打开时关闭设置；输入框聚焦且会话运行中时取消运行。',
  },
  {
    keys: ['Enter'],
    label: '发送消息',
    detail: '输入法组合期间不发送；会话运行中普通 Enter 不发送。',
  },
  {
    keys: ['Shift', 'Enter'],
    label: '消息内换行',
    detail: '不触发发送。',
  },
  {
    keys: ['Ctrl/Cmd', 'Enter'],
    label: '运行中强制发送 / 普通发送',
    detail: '会话运行中也可提交当前输入。',
  },
  {
    keys: ['↑', '↓'],
    label: '设置搜索选择结果',
    detail: '搜索框聚焦且有结果时循环切换高亮项。',
  },
  {
    keys: ['Enter'],
    label: '打开当前设置搜索结果',
    detail: '搜索框内按下 Enter 跳到高亮分页。',
  },
  {
    keys: ['Esc'],
    label: '清空 / 关闭设置搜索',
    detail: '有查询时先清空，再按一次关闭图标轨搜索浮层。',
  },
]

/** Real, currently wired shortcuts only; no speculative bindings. */
export function ShortcutsSection() {
  return (
    <SettingsPage label="键盘快捷键">
      <div className="flex min-w-0 flex-col gap-3">
        <SettingsGroupHeading title="当前已实现的快捷键" />
        <SettingsGroupCard>
          <ul className="settings-shortcut-list">
            {SHORTCUTS.map((shortcut) => (
              <li
                key={`${shortcut.keys.join('+')}:${shortcut.label}`}
                className="settings-shortcut-row grid grid-cols-1 items-center gap-2 border-t border-border px-4 py-3 first:border-t-0 sm:grid-cols-[12rem_minmax(0,1fr)] sm:gap-4"
              >
                <span className="settings-shortcut-keys flex flex-wrap items-center gap-1">
                  {shortcut.keys.map((key, index) => (
                    <span
                      key={`${key}:${index}`}
                      className="settings-shortcut-key inline-flex items-center gap-1"
                    >
                      {index > 0 && (
                        <span className="settings-shortcut-plus text-ui-xs text-foreground-subtlest">
                          +
                        </span>
                      )}
                      <Kbd>{key}</Kbd>
                    </span>
                  ))}
                </span>
                <span className="settings-shortcut-text flex min-w-0 flex-col gap-0.5">
                  <span className="settings-shortcut-label text-ui-base font-medium text-foreground">
                    {shortcut.label}
                  </span>
                  <span className="settings-shortcut-detail text-ui-sm leading-5 text-foreground-subtle">
                    {shortcut.detail}
                  </span>
                </span>
              </li>
            ))}
          </ul>
        </SettingsGroupCard>
      </div>
    </SettingsPage>
  )
}
