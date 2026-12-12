/** Right detail column: session facts and one selected message, all read-only. */
import { IconClose, IconFolder, IconLock, IconSpark } from './Icons'
import { maskShareToken } from './api'
import {
  contentSize,
  roleLabel,
  statusLabel,
  statusTone,
  type RoleCounts,
  type ShareMessage,
  type SharePayload,
} from './types'

export interface WebDetailsProps {
  payload: SharePayload
  counts: RoleCounts
  selectedIndex: number | null
  selectedMessage: ShareMessage | undefined
  token: string
  onSelect: (index: number | null) => void
  onClose: () => void
}

export function WebDetails({
  payload,
  counts,
  selectedIndex,
  selectedMessage,
  token,
  onSelect,
  onClose,
}: WebDetailsProps) {
  const selected = selectedIndex !== null && selectedMessage !== undefined
  const title = payload.title.trim() === '' ? '未命名会话' : payload.title.trim()
  return (
    <aside className="web-details" aria-label="详情">
      <div className="web-details-header">
        <div>
          <div className="web-details-kicker">只读</div>
          <h2 className="web-details-title">详情</h2>
        </div>
        <button type="button" className="web-icon-button" aria-label="关闭详情面板" onClick={onClose}>
          <IconClose />
        </button>
      </div>

      <div className="web-details-body">
        {selected && selectedMessage !== undefined ? (
          <>
            <button type="button" className="web-back-button" onClick={() => onSelect(null)}>
              返回概览
            </button>
            <section className="web-detail-card" aria-label="消息详情">
              <div className="web-detail-card-heading">
                <IconSpark size={15} />
                <strong>消息详情</strong>
              </div>
              <dl className="web-facts">
                <div>
                  <dt>角色</dt>
                  <dd>{roleLabel(selectedMessage.role)}</dd>
                </div>
                <div>
                  <dt>位置</dt>
                  <dd>#{selectedIndex + 1}</dd>
                </div>
                <div>
                  <dt>大小</dt>
                  <dd>{contentSize(selectedMessage.content)}</dd>
                </div>
              </dl>
              <div className="web-detail-label">完整内容</div>
              <pre className="web-detail-content">
                {selectedMessage.content.trim() === '' ? '（空内容）' : selectedMessage.content}
              </pre>
            </section>
            <ReadonlyNote />
          </>
        ) : (
          <>
            <section className="web-detail-card" aria-label="会话概览">
              <div className="web-detail-card-heading">
                <IconSpark size={15} />
                <strong>会话概览</strong>
              </div>
              <h3 className="web-detail-session-title" title={title}>
                {title}
              </h3>
              <dl className="web-facts">
                <div>
                  <dt>状态</dt>
                  <dd>
                    <span className="web-status-dot" data-tone={statusTone(payload.status)} />{' '}
                    {statusLabel(payload.status)}
                  </dd>
                </div>
                <div>
                  <dt>消息</dt>
                  <dd>{counts.total} 条</dd>
                </div>
                <div>
                  <dt>最后序号</dt>
                  <dd>{payload.lastSeq}</dd>
                </div>
                <div>
                  <dt>执行位置</dt>
                  <dd>{payload.executionLocation || '本机 · 只读'}</dd>
                </div>
                <div className="web-fact-wide">
                  <dt>会话 id</dt>
                  <dd className="web-mono">{payload.sessionId || '—'}</dd>
                </div>
                <div className="web-fact-wide">
                  <dt>工作区</dt>
                  <dd className="web-mono">
                    <IconFolder size={13} /> {payload.workspace || '未记录'}
                  </dd>
                </div>
                <div className="web-fact-wide">
                  <dt>分享令牌</dt>
                  <dd className="web-mono" title="令牌仅存在于当前地址栏">
                    {token === '' ? '—' : maskShareToken(token)}
                  </dd>
                </div>
              </dl>
            </section>

            <section className="web-detail-card" aria-label="消息统计">
              <div className="web-detail-card-heading">
                <IconSpark size={15} />
                <strong>消息统计</strong>
              </div>
              <div className="web-stat-grid">
                <div>
                  <span className="web-stat-value">{counts.user}</span>
                  <span className="web-stat-label">用户</span>
                </div>
                <div>
                  <span className="web-stat-value">{counts.assistant}</span>
                  <span className="web-stat-label">助手</span>
                </div>
                <div>
                  <span className="web-stat-value">{counts.tool}</span>
                  <span className="web-stat-label">工具</span>
                </div>
              </div>
            </section>

            <ReadonlyNote />
          </>
        )}
      </div>
    </aside>
  )
}

function ReadonlyNote() {
  return (
    <div className="web-readonly-note">
      <IconLock size={15} />
      <div>
        <strong>只读审阅</strong>
        <p>此页面只能读取分享快照，不接收消息、不提交意图，也不会触发任何工具或命令。</p>
      </div>
    </div>
  )
}
