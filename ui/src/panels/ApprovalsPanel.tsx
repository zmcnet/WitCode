import { ShieldCheck } from 'lucide-react'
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
 * panels.css only removes the chat-surface chrome for the narrow panel.
 */
export function ApprovalsPanel({ approvals, onApproval }: ApprovalsPanelProps) {
  if (approvals.length === 0) {
    return (
      <PanelEmpty
        title="暂无待审批"
        hint="需要写入文件或执行命令时，审批请求会在这里出现。"
        icon={<ShieldCheck />}
      />
    )
  }

  return (
    <div className="panel-approvals flex min-w-0 flex-col gap-2.5">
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
