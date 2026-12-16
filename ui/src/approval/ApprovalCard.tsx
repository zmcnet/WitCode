import { useId, useState } from 'react'
import {
  Ban,
  Check,
  CircleAlert,
  Clock,
  Pencil,
  Plug,
  Terminal,
  Trash2,
  X,
} from 'lucide-react'
import { Alert } from '../components/ui/alert'
import { Badge } from '../components/ui/badge'
import { Button } from '../components/ui/button'
import { cn } from '../components/lib/utils'
import {
  approvalDecisionIntent,
  type ApprovalDecisionIntent,
} from '../lib/approvalIntent'
import { DiffView } from './DiffView'
import {
  ACTION_EN_LABELS,
  ACTION_LABELS,
  KIND_LABELS,
  RISK_LABELS,
} from './labels'
import { RejectionInput } from './RejectionInput'
import { ScopeConfirm } from './ScopeConfirm'
import type {
  ApprovalAction,
  ApprovalCardModel,
  ApprovalCommandSubject,
  ApprovalDeleteSubject,
  ApprovalEditSubject,
  ApprovalKind,
  ApprovalMcpSubject,
  ApprovalScope,
  RiskLevel,
} from './types'
import './approval.css'

interface ApprovalCardProps {
  model: ApprovalCardModel
  /** Receives a closed-set intent; the card never applies it locally. */
  onDecision: (intent: ApprovalDecisionIntent) => void
  /** Disables interactions while the host settles a previous intent. */
  pending?: boolean
}

type PanelMode = 'idle' | 'deny' | 'session'

interface Draft {
  mode: PanelMode
  reason: string
  scope: ApprovalScope
  scopeConfirmed: boolean
}

const EMPTY_DRAFT: Draft = {
  mode: 'idle',
  reason: '',
  scope: 'session',
  scopeConfirmed: false,
}

const RISK_BADGE_CLASS: Record<RiskLevel, string> = {
  low: 'border-transparent bg-success-surface text-success-surface-foreground',
  medium: 'border-transparent bg-warning-surface text-warning-surface-foreground',
  high: 'border-transparent bg-destructive-surface text-destructive-surface-foreground',
  critical: 'border-transparent bg-destructive text-destructive-foreground',
}

const FIELD_LABEL_CLASS =
  'approval-field-label text-ui-xs font-medium text-foreground-subtlest'
const CODE_BLOCK_CLASS =
  'approval-code m-0 overflow-auto rounded-md border border-border bg-background px-2.5 py-2 font-mono text-ui-sm leading-relaxed text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-input-border-focused'
const HINT_CLASS = 'approval-hint text-ui-sm leading-relaxed text-foreground-subtlest'
const WARN_NOTE_CLASS =
  'approval-note approval-note-warn rounded-md border border-warning/30 bg-warning-surface px-2.5 py-2 leading-relaxed text-warning-surface-foreground'

function draftKey(model: ApprovalCardModel): string {
  return `${model.itemId}\u0000${model.correlationId}\u0000${model.argsHash}`
}

function shortId(value: string): string {
  return value.length > 14 ? `${value.slice(0, 10)}…` : value
}

function shellQuote(argument: string): string {
  if (argument.length === 0) return "''"
  if (/^[A-Za-z0-9_@%+=:,./-]+$/.test(argument)) return argument
  return `'${argument.replace(/'/g, "'\\''")}'`
}

function formatArgv(argv: string[]): string {
  return argv.map(shellQuote).join(' ')
}

function formatJson(value: unknown): string {
  if (value === undefined) return '{}'
  try {
    return JSON.stringify(value, null, 2) ?? String(value)
  } catch {
    return String(value)
  }
}

function KindIcon({ kind }: { kind: ApprovalKind }) {
  switch (kind) {
    case 'command':
      return <Terminal className="size-4" aria-hidden="true" />
    case 'edit':
      return <Pencil className="size-4" aria-hidden="true" />
    case 'delete':
      return <Trash2 className="size-4" aria-hidden="true" />
    case 'mcp':
      return <Plug className="size-4" aria-hidden="true" />
  }
}

function ActionIcon({ action }: { action: ApprovalAction }) {
  switch (action) {
    case 'approve':
      return <Check className="size-3.5" aria-hidden="true" />
    case 'approve_for_session':
      return <Clock className="size-3.5" aria-hidden="true" />
    case 'deny':
      return <X className="size-3.5" aria-hidden="true" />
    case 'abort':
      return <Ban className="size-3.5" aria-hidden="true" />
  }
}

function MissingSubject({ kind }: { kind: ApprovalCardModel['kind'] }) {
  return (
    <Alert className={cn(WARN_NOTE_CLASS, 'approval-note-warn')}>
      <CircleAlert className="size-4 shrink-0" aria-hidden="true" />
      <span>
        缺少{KIND_LABELS[kind]}详情，无法预览。（fail-closed：请拒绝或中止）
      </span>
    </Alert>
  )
}

function CommandSubjectView({ subject }: { subject: ApprovalCommandSubject }) {
  return (
    <section
      className="approval-subject flex min-w-0 flex-col gap-2.5 rounded-lg border border-border bg-surface p-3"
      aria-label="命令详情"
    >
      <div className="approval-field flex min-w-0 flex-col gap-1">
        <span className={FIELD_LABEL_CLASS}>命令</span>
        <pre
          className={cn(
            CODE_BLOCK_CLASS,
            'approval-command-argv whitespace-pre-wrap [overflow-wrap:anywhere]',
          )}
        >
          {formatArgv(subject.argv) || '（空命令）'}
        </pre>
      </div>
      <div className="approval-field flex min-w-0 flex-col gap-1">
        <span className={FIELD_LABEL_CLASS}>工作目录</span>
        <code className="approval-path inline-block w-fit max-w-full rounded-sm border border-border bg-background px-1.5 py-0.5 font-mono text-ui-sm text-foreground [overflow-wrap:anywhere]">
          {subject.cwd}
        </code>
      </div>
    </section>
  )
}

function EditSubjectView({ subject }: { subject: ApprovalEditSubject }) {
  return (
    <section
      className="approval-subject flex min-w-0 flex-col gap-2.5 rounded-lg border border-border bg-surface p-3"
      aria-label="编辑详情"
    >
      <div className="approval-field flex min-w-0 flex-col gap-1">
        <span className={FIELD_LABEL_CLASS}>文件</span>
        <code className="approval-path inline-block w-fit max-w-full rounded-sm border border-border bg-background px-1.5 py-0.5 font-mono text-ui-sm text-foreground [overflow-wrap:anywhere]">
          {subject.path}
        </code>
      </div>
      <div className="approval-field flex min-w-0 flex-col gap-1">
        <span className={FIELD_LABEL_CLASS}>变更预览</span>
        <DiffView diff={subject.diff} />
      </div>
    </section>
  )
}

function DeleteSubjectView({ subject }: { subject: ApprovalDeleteSubject }) {
  return (
    <section
      className="approval-subject flex min-w-0 flex-col gap-2.5 rounded-lg border border-border bg-surface p-3"
      aria-label="删除详情"
    >
      <div className="approval-field flex min-w-0 flex-col gap-1">
        <span className={FIELD_LABEL_CLASS}>
          待删除文件（{subject.paths.length}）
        </span>
        {subject.paths.length === 0 ? (
          <p className={HINT_CLASS}>未提供删除路径。</p>
        ) : (
          <ul className="approval-paths m-0 list-disc pl-5 font-mono text-ui-sm text-foreground marker:text-foreground-subtlest [&>li+li]:mt-1">
            {subject.paths.map((path, index) => (
              <li key={`${index}:${path}`}>
                <code className="approval-path font-mono text-ui-sm text-foreground [overflow-wrap:anywhere]">
                  {path}
                </code>
              </li>
            ))}
          </ul>
        )}
      </div>
    </section>
  )
}

function McpSubjectView({ subject }: { subject: ApprovalMcpSubject }) {
  return (
    <section
      className="approval-subject flex min-w-0 flex-col gap-2.5 rounded-lg border border-border bg-surface p-3"
      aria-label="MCP 调用详情"
    >
      <div className="approval-mcp-head grid grid-cols-2 gap-2.5">
        <div className="approval-field flex min-w-0 flex-col gap-1">
          <span className={FIELD_LABEL_CLASS}>Server</span>
          <code className="approval-path inline-block w-fit max-w-full rounded-sm border border-border bg-background px-1.5 py-0.5 font-mono text-ui-sm text-foreground [overflow-wrap:anywhere]">
            {subject.serverId}
          </code>
        </div>
        <div className="approval-field flex min-w-0 flex-col gap-1">
          <span className={FIELD_LABEL_CLASS}>Tool</span>
          <code className="approval-path inline-block w-fit max-w-full rounded-sm border border-border bg-background px-1.5 py-0.5 font-mono text-ui-sm text-foreground [overflow-wrap:anywhere]">
            {subject.toolName}
          </code>
        </div>
      </div>
      <div className="approval-field flex min-w-0 flex-col gap-1">
        <span className={FIELD_LABEL_CLASS}>参数</span>
        <pre className={cn(CODE_BLOCK_CLASS, 'approval-mcp-args max-h-56')}>
          {formatJson(subject.args)}
        </pre>
      </div>
    </section>
  )
}

function SubjectDetails({ model }: { model: ApprovalCardModel }) {
  switch (model.kind) {
    case 'command':
      return model.command ? (
        <CommandSubjectView subject={model.command} />
      ) : (
        <MissingSubject kind="command" />
      )
    case 'edit':
      return model.edit ? (
        <EditSubjectView subject={model.edit} />
      ) : (
        <MissingSubject kind="edit" />
      )
    case 'delete':
      return model.delete ? (
        <DeleteSubjectView subject={model.delete} />
      ) : (
        <MissingSubject kind="delete" />
      )
    case 'mcp':
      return model.mcp ? (
        <McpSubjectView subject={model.mcp} />
      ) : (
        <MissingSubject kind="mcp" />
      )
  }
}

interface ActionButtonProps {
  action: ApprovalAction
  onClick: () => void
  disabled: boolean
  variant?: 'primary' | 'outline' | 'ghost'
}

function ActionButton({
  action,
  onClick,
  disabled,
  variant = 'outline',
}: ActionButtonProps) {
  const buttonVariant =
    variant === 'primary' ? 'default' : variant === 'ghost' ? 'ghost' : 'outline'

  return (
    <Button
      type="button"
      variant={buttonVariant}
      size="default"
      className={cn(
        'approval-action-button rounded-lg',
        action === 'abort' &&
          'text-foreground-subtle hover:bg-destructive/10 hover:text-destructive',
        action === 'deny' && 'text-foreground-subtle hover:text-foreground',
      )}
      disabled={disabled}
      onClick={onClick}
    >
      <ActionIcon action={action} />
      {ACTION_LABELS[action]}
      <span className="approval-action-en text-ui-xs font-normal opacity-60">
        {ACTION_EN_LABELS[action]}
      </span>
    </Button>
  )
}

/**
 * One approval card for command/edit/delete/MCP subjects.
 *
 * Props are projected data only. Clicking a button emits a deliberate intent
 * with the current `correlationId`/`argsHash`; nothing is marked approved or
 * rejected until the host sends back a projection update.
 */
export function ApprovalCard({
  model,
  onDecision,
  pending = false,
}: ApprovalCardProps) {
  const titleId = useId()
  const key = draftKey(model)
  const [draftState, setDraftState] = useState<{
    key: string
    draft: Draft
  } | null>(null)

  const draft =
    draftState !== null && draftState.key === key ? draftState.draft : EMPTY_DRAFT

  const updateDraft = (patch: Partial<Draft>) => {
    setDraftState({ key, draft: { ...draft, ...patch } })
  }

  const busy = pending
  const has = (action: ApprovalAction) => model.actions.includes(action)

  const emit = (
    decision: ApprovalAction,
    reason?: string,
    scope?: ApprovalScope,
  ) => {
    onDecision(approvalDecisionIntent(model, decision, reason, scope))
  }

  const closePanel = () => {
    updateDraft({
      mode: 'idle',
      reason: '',
      scope: 'session',
      scopeConfirmed: false,
    })
  }

  const openSessionPanel = () => {
    updateDraft({
      mode: 'session',
      reason: '',
      scope: 'session',
      scopeConfirmed: false,
    })
  }

  const confirmScope = draft.scope !== 'session' && !draft.scopeConfirmed

  return (
    <article
      className={cn(
        `approval-card approval-card-${model.kind} approval-risk-${model.riskLevel}`,
        'flex min-w-0 flex-col gap-3 rounded-xl border border-card-border bg-card p-4 text-ui-base text-foreground shadow-xs',
        busy && 'opacity-75',
      )}
      aria-labelledby={titleId}
      aria-busy={busy}
      data-item-id={model.itemId}
      data-correlation-id={model.correlationId}
      data-args-hash={model.argsHash}
    >
      <header className="approval-card-header flex min-w-0 flex-col gap-1.5">
        <div className="approval-card-heading flex min-w-0 flex-wrap items-center gap-2">
          <span
            className="flex size-7 shrink-0 items-center justify-center rounded-lg border border-border bg-surface text-foreground-subtle"
            aria-hidden="true"
          >
            <KindIcon kind={model.kind} />
          </span>
          <h3
            id={titleId}
            className="approval-card-title min-w-0 text-ui-base font-medium text-foreground"
          >
            {model.title}
          </h3>
          <Badge
            variant="secondary"
            className="approval-kind-badge border-transparent bg-tag text-foreground-subtle"
          >
            {KIND_LABELS[model.kind]}
          </Badge>
          <Badge
            variant="secondary"
            className={cn(
              `approval-risk-badge approval-risk-badge-${model.riskLevel}`,
              RISK_BADGE_CLASS[model.riskLevel],
            )}
            aria-label={`风险等级：${RISK_LABELS[model.riskLevel]}`}
          >
            风险 {RISK_LABELS[model.riskLevel]}
          </Badge>
        </div>
        <p className="approval-reason break-words text-ui-sm leading-relaxed text-foreground-subtle">
          {model.reason}
        </p>
        <p className="approval-meta flex flex-wrap gap-x-3 gap-y-1 font-mono text-ui-xs text-foreground-subtlest">
          <span title={model.correlationId}>
            correlation {shortId(model.correlationId)}
          </span>
          <span title={model.argsHash}>args {shortId(model.argsHash)}</span>
        </p>
      </header>

      <SubjectDetails model={model} />

      <footer className="approval-actions flex flex-wrap items-center gap-1.5">
        {has('approve') && (
          <ActionButton
            action="approve"
            variant="primary"
            disabled={busy}
            onClick={() => emit('approve')}
          />
        )}
        {has('approve_for_session') && (
          <ActionButton
            action="approve_for_session"
            variant="outline"
            disabled={busy}
            onClick={openSessionPanel}
          />
        )}
        {has('deny') && (
          <ActionButton
            action="deny"
            variant="ghost"
            disabled={busy}
            onClick={() => updateDraft({ mode: 'deny' })}
          />
        )}
        {has('abort') && (
          <ActionButton
            action="abort"
            variant="ghost"
            disabled={busy}
            onClick={() => emit('abort')}
          />
        )}
        {model.actions.length === 0 && (
          <p className={HINT_CLASS}>宿主未提供可用的审批操作。</p>
        )}
      </footer>

      {draft.mode === 'deny' && has('deny') && (
        <div
          className="approval-panel flex min-w-0 flex-col gap-3 rounded-lg border border-border bg-surface p-3"
          role="group"
          aria-label="拒绝审批"
        >
          <RejectionInput
            kind={model.kind}
            value={draft.reason}
            disabled={busy}
            onChange={(reason) => updateDraft({ reason })}
          />
          <div className="approval-panel-actions flex flex-wrap items-center justify-end gap-1.5">
            <Button
              type="button"
              variant="ghost"
              size="default"
              className="rounded-lg"
              disabled={busy}
              onClick={closePanel}
            >
              取消
            </Button>
            <Button
              type="button"
              variant="outline"
              size="default"
              className="rounded-lg border-destructive/40 text-destructive hover:border-destructive/50 hover:bg-destructive-surface hover:text-destructive-surface-foreground"
              disabled={busy}
              onClick={() => emit('deny', draft.reason)}
            >
              确认拒绝{' '}
              <span className="approval-action-en text-ui-xs font-normal opacity-60">
                Confirm deny
              </span>
            </Button>
          </div>
        </div>
      )}

      {draft.mode === 'session' && has('approve_for_session') && (
        <div
          className="approval-panel flex min-w-0 flex-col gap-3 rounded-lg border border-border bg-surface p-3"
          role="group"
          aria-label="会话批准确认"
        >
          <ScopeConfirm
            scope={draft.scope}
            confirmed={draft.scopeConfirmed}
            disabled={busy}
            onScopeChange={(scope) =>
              updateDraft({ scope, scopeConfirmed: false })
            }
            onConfirmedChange={(scopeConfirmed) =>
              updateDraft({ scopeConfirmed })
            }
          />
          <div className="approval-panel-actions flex flex-wrap items-center justify-end gap-1.5">
            <Button
              type="button"
              variant="ghost"
              size="default"
              className="rounded-lg"
              disabled={busy}
              onClick={closePanel}
            >
              取消
            </Button>
            <Button
              type="button"
              variant="default"
              size="default"
              className="rounded-lg"
              disabled={busy || confirmScope}
              onClick={() => emit('approve_for_session', undefined, draft.scope)}
            >
              确认批准{' '}
              <span className="approval-action-en text-ui-xs font-normal opacity-60">
                Confirm
              </span>
            </Button>
          </div>
        </div>
      )}
    </article>
  )
}
