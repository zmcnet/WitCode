import type { ApprovalRequestItem } from '../approval'
import type { ApprovalDecisionIntent } from '../lib/approvalIntent'
import { ApprovalInbox } from '../approval'
import { PanelEmpty } from './PanelEmpty'

export interface ApprovalsPanelProps {
  approvals: ApprovalRequestItem[]
  onApproval: (intent: ApprovalDecisionIntent) => void
}

/**
 * Pending approvals inside the 360px side panel. The card keeps its full P9
 * semantics (closed action set, args hash, rejection reason, scope confirm);
 * panels.css only compacts padding for the narrow surface.
 */
export function ApprovalsPanel({ approvals, onApproval }: ApprovalsPanelProps) {
  if (approvals.length === 0) {
    return (
      <PanelEmpty
        title="暂无待审批"
        hint="需要写入文件或执行命令时，审批请求会在这里出现。"
        icon={
          <svg
            width="18"
            height="18"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            strokeWidth="1.6"
            strokeLinecap="round"
            strokeLinejoin="round"
            focusable="false"
          >
            <path d="M12 3l7 3v5c0 4.4-3 8.3-7 10-4-1.7-7-5.6-7-10V6l7-3z" />
            <path d="M9 12l2 2 4-4" />
          </svg>
        }
      />
    )
  }

  return (
    <div className="panel-approvals">
      <ApprovalInbox
        items={approvals}
        className="panel-approval-list"
        title="待审批"
        onAnswer={async (_item, intent) => {
          // Await thenable host answers so the card stays pending until the
          // host accepted the intent.
          await (onApproval(intent) as unknown)
        }}
      />
    </div>
  )
}
