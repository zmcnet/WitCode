import { useId, useState } from 'react'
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
  ApprovalMcpSubject,
  ApprovalScope,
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

function MissingSubject({ kind }: { kind: ApprovalCardModel['kind'] }) {
  return (
    <p className="approval-note approval-note-warn">
      缺少{KIND_LABELS[kind]}详情，无法预览。（fail-closed：请拒绝或中止）
    </p>
  )
}

function CommandSubjectView({ subject }: { subject: ApprovalCommandSubject }) {
  return (
    <section className="approval-subject" aria-label="命令详情">
      <div className="approval-field">
        <span className="approval-field-label">命令</span>
        <pre className="approval-code approval-command-argv">
          {formatArgv(subject.argv) || '（空命令）'}
        </pre>
      </div>
      <div className="approval-field">
        <span className="approval-field-label">工作目录</span>
        <code className="approval-path">{subject.cwd}</code>
      </div>
    </section>
  )
}

function EditSubjectView({ subject }: { subject: ApprovalEditSubject }) {
  return (
    <section className="approval-subject" aria-label="编辑详情">
      <div className="approval-field">
        <span className="approval-field-label">文件</span>
        <code className="approval-path">{subject.path}</code>
      </div>
      <div className="approval-field">
        <span className="approval-field-label">变更预览</span>
        <DiffView diff={subject.diff} />
      </div>
    </section>
  )
}

function DeleteSubjectView({ subject }: { subject: ApprovalDeleteSubject }) {
  return (
    <section className="approval-subject" aria-label="删除详情">
      <div className="approval-field">
        <span className="approval-field-label">
          待删除文件（{subject.paths.length}）
        </span>
        {subject.paths.length === 0 ? (
          <p className="approval-hint">未提供删除路径。</p>
        ) : (
          <ul className="approval-paths">
            {subject.paths.map((path, index) => (
              <li key={`${index}:${path}`}>
                <code className="approval-path">{path}</code>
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
    <section className="approval-subject" aria-label="MCP 调用详情">
      <div className="approval-mcp-head">
        <div className="approval-field">
          <span className="approval-field-label">Server</span>
          <code className="approval-path">{subject.serverId}</code>
        </div>
        <div className="approval-field">
          <span className="approval-field-label">Tool</span>
          <code className="approval-path">{subject.toolName}</code>
        </div>
      </div>
      <div className="approval-field">
        <span className="approval-field-label">参数</span>
        <pre className="approval-code approval-mcp-args">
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
  variant?: 'primary' | 'default' | 'ghost'
}

function ActionButton({
  action,
  onClick,
  disabled,
  variant = 'default',
}: ActionButtonProps) {
  const className =
    variant === 'primary'
      ? 'btn btn-primary'
      : variant === 'ghost'
        ? 'btn btn-ghost'
        : 'btn'

  return (
    <button
      type="button"
      className={className}
      disabled={disabled}
      onClick={onClick}
    >
      {ACTION_LABELS[action]}{' '}
      <span className="approval-action-en">{ACTION_EN_LABELS[action]}</span>
    </button>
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
      className={`approval-card approval-card-${model.kind} approval-risk-${model.riskLevel}`}
      aria-labelledby={titleId}
      aria-busy={busy}
      data-item-id={model.itemId}
      data-correlation-id={model.correlationId}
      data-args-hash={model.argsHash}
    >
      <header className="approval-card-header">
        <div className="approval-card-heading">
          <h3 id={titleId} className="approval-card-title">
            {model.title}
          </h3>
          <span className="approval-kind-badge">{KIND_LABELS[model.kind]}</span>
          <span
            className={`approval-risk-badge approval-risk-badge-${model.riskLevel}`}
            aria-label={`风险等级：${RISK_LABELS[model.riskLevel]}`}
          >
            风险 {RISK_LABELS[model.riskLevel]}
          </span>
        </div>
        <p className="approval-reason">{model.reason}</p>
        <p className="approval-meta">
          <span title={model.correlationId}>
            correlation {shortId(model.correlationId)}
          </span>
          <span title={model.argsHash}>args {shortId(model.argsHash)}</span>
        </p>
      </header>

      <SubjectDetails model={model} />

      <footer className="approval-actions">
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
          <p className="approval-hint">宿主未提供可用的审批操作。</p>
        )}
      </footer>

      {draft.mode === 'deny' && has('deny') && (
        <div className="approval-panel" role="group" aria-label="拒绝审批">
          <RejectionInput
            kind={model.kind}
            value={draft.reason}
            disabled={busy}
            onChange={(reason) => updateDraft({ reason })}
          />
          <div className="approval-panel-actions">
            <button
              type="button"
              className="btn btn-ghost"
              disabled={busy}
              onClick={closePanel}
            >
              取消
            </button>
            <button
              type="button"
              className="btn btn-danger"
              disabled={busy}
              onClick={() => emit('deny', draft.reason)}
            >
              确认拒绝 <span className="approval-action-en">Confirm deny</span>
            </button>
          </div>
        </div>
      )}

      {draft.mode === 'session' && has('approve_for_session') && (
        <div className="approval-panel" role="group" aria-label="会话批准确认">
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
          <div className="approval-panel-actions">
            <button
              type="button"
              className="btn btn-ghost"
              disabled={busy}
              onClick={closePanel}
            >
              取消
            </button>
            <button
              type="button"
              className="btn btn-primary"
              disabled={busy || confirmScope}
              onClick={() => emit('approve_for_session', undefined, draft.scope)}
            >
              确认批准 <span className="approval-action-en">Confirm</span>
            </button>
          </div>
        </div>
      )}
    </article>
  )
}
