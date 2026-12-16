import { useState } from 'react'
import { TriangleAlert } from 'lucide-react'
import { Button } from '../components/ui/button'
import type { RecoveryNotice } from '../lib/projection'

export interface RecoveryBannerProps {
  /** Optional notice projected from the core (decision 0011 §5). */
  recovery?: RecoveryNotice | null
}

/**
 * P11 recovery banner.
 *
 * Purely informational: the core has already settled interrupted steps and
 * orphaned tool calls, and it never restores files automatically. Dismissal is
 * local UI state and is never written back to the projection; a new recovery
 * epoch shows the banner again.
 */
export function RecoveryBanner({ recovery }: RecoveryBannerProps) {
  const [dismissedEpoch, setDismissedEpoch] = useState<number | null>(null)

  if (!recovery || !recovery.interrupted || dismissedEpoch === recovery.epoch) {
    return null
  }

  return (
    <div
      className="recovery-banner flex min-w-0 items-start justify-between gap-2 rounded-lg border border-warning/40 bg-warning-surface p-2.5 text-warning-surface-foreground"
      role="status"
      aria-live="polite"
    >
      <div className="recovery-banner-text flex min-w-0 items-start gap-2">
        <TriangleAlert
          className="mt-0.5 size-4 shrink-0"
          aria-hidden="true"
        />
        <div className="flex min-w-0 flex-col gap-0.5">
          <strong className="text-ui-sm font-medium">
            上次运行中断，已恢复
          </strong>
          <span className="text-ui-xs">
            恢复 epoch {recovery.epoch}
            {recovery.note ? ` · ${recovery.note}` : ''}
          </span>
          <span className="recovery-banner-detail text-ui-xs leading-5 opacity-90">
            已结算中断的 step 与孤儿工具调用，文件未自动回滚。bash、MCP
            与外部命令的副作用可能不可回滚，请先核对工作区与外部状态。
          </span>
        </div>
      </div>
      <Button
        type="button"
        variant="outline"
        size="xs"
        className="h-6 shrink-0 border-warning/40 bg-transparent px-2 text-ui-xs text-warning-surface-foreground hover:bg-warning/10 hover:text-warning-surface-foreground"
        aria-label="关闭恢复提示"
        onClick={() => setDismissedEpoch(recovery.epoch)}
      >
        知道了
      </Button>
    </div>
  )
}
