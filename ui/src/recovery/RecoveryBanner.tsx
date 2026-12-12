import { useState } from 'react'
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
    <div className="banner banner-recovery" role="status" aria-live="polite">
      <div className="banner-text">
        <strong>上次运行中断，已恢复</strong>
        <span>
          恢复 epoch {recovery.epoch}
          {recovery.note ? ` · ${recovery.note}` : ''}
        </span>
        <span className="banner-detail">
          已结算中断的 step 与孤儿工具调用，文件未自动回滚。bash、MCP
          与外部命令的副作用可能不可回滚，请先核对工作区与外部状态。
        </span>
      </div>
      <button
        type="button"
        className="btn btn-small"
        aria-label="关闭恢复提示"
        onClick={() => setDismissedEpoch(recovery.epoch)}
      >
        知道了
      </button>
    </div>
  )
}
