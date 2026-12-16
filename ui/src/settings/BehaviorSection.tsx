import type { Settings } from './types'
import {
  SettingsGroupCard,
  SettingsGroupHeading,
  SettingsHint,
  SettingsInfoRow,
  SettingsPage,
} from './SettingsUi'

interface BehaviorSectionProps {
  draft: Settings | null
}

/**
 * Read-only behavior summary. Approval/sandbox policy is owned by the host
 * profile; this page never renders fake toggles for it.
 */
export function BehaviorSection({ draft }: BehaviorSectionProps) {
  return (
    <SettingsPage label="行为与工具">
      <div className="flex min-w-0 flex-col gap-3">
        <SettingsGroupHeading title="当前生效策略" />
        <SettingsGroupCard>
          <SettingsInfoRow
            label="审批模式"
            value="写入/命令需审批"
            detail="宿主审批闭集；always_ask 不可豁免。"
          />
          <SettingsInfoRow
            label="沙箱"
            value="不可用即拒绝执行"
            detail="工具执行边界由宿主执行器报告，fail-closed。"
          />
          <SettingsInfoRow
            label="每 turn 最大步数"
            value={draft === null ? '—' : String(draft.max_steps_per_turn)}
            detail="可在「常规」页修改。"
          />
        </SettingsGroupCard>
        <SettingsHint>
          审批模式与沙箱策略在 Profile / 宿主设置中配置；本页只读展示，
          不提供会绕过 fail-closed 的开关。
        </SettingsHint>
      </div>
    </SettingsPage>
  )
}
