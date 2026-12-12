import type { Settings } from './types'

interface BehaviorSectionProps {
  draft: Settings | null
}

function ReadonlyRow({
  label,
  value,
  detail,
}: {
  label: string
  value: string
  detail?: string
}) {
  return (
    <div className="settings-readonly-row">
      <span className="settings-readonly-label">{label}</span>
      <span className="settings-readonly-value">
        {value}
        {detail ? <span className="settings-readonly-detail">{detail}</span> : null}
      </span>
    </div>
  )
}

/**
 * Read-only behavior summary. Approval/sandbox policy is owned by the host
 * profile; this page never renders fake toggles for it.
 */
export function BehaviorSection({ draft }: BehaviorSectionProps) {
  return (
    <section className="settings-page" aria-label="行为与工具">
      <div className="settings-card">
        <h2 className="settings-card-title">当前生效策略</h2>
        <ReadonlyRow
          label="审批模式"
          value="写入/命令需审批"
          detail="宿主审批闭集；always_ask 不可豁免。"
        />
        <ReadonlyRow
          label="沙箱"
          value="不可用即拒绝执行"
          detail="工具执行边界由宿主执行器报告，fail-closed。"
        />
        <ReadonlyRow
          label="每 turn 最大步数"
          value={
            draft === null ? '—' : String(draft.max_steps_per_turn)
          }
          detail="可在「常规」页修改。"
        />
        <p className="settings-hint">
          审批模式与沙箱策略在 Profile / 宿主设置中配置；本页只读展示，
          不提供会绕过 fail-closed 的开关。
        </p>
      </div>
    </section>
  )
}
