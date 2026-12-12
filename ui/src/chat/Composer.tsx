import {
  useCallback,
  useLayoutEffect,
  useRef,
  type KeyboardEvent,
} from 'react'
import {
  IconArrowUp,
  IconPaperclip,
  IconShield,
  IconStop,
} from '../components/icons'
import { MAX_MESSAGE_CHARS } from '../lib/projection'

export interface ComposerMeta {
  providerLabel: string
  modelLabel: string
  approvalLabel: string
}

export interface ComposerProps {
  value: string
  onChange: (value: string) => void
  /** Submits the text; the parent owns clearing on success. */
  onSend: (text: string) => void
  onCancel: () => void
  canSend: boolean
  running: boolean
  status: 'idle' | 'running' | 'closed'
  meta: ComposerMeta
  /** Registers the internal textarea with the parent (focus after prompts). */
  onTextareaReady?: (element: HTMLTextAreaElement | null) => void
  /** Registers the form so the parent can track its height (jump-to-bottom). */
  onFormReady?: (element: HTMLFormElement | null) => void
  autoFocus?: boolean
}

const MIN_ROWS = 1
const MAX_ROWS = 8
const FALLBACK_LINE_HEIGHT = 20

/**
 * Dense floating composer: 1–8 auto-growing rows, Enter sends, Shift+Enter adds
 * a newline, Esc cancels a running turn. The text is never sent optimistically.
 */
export function Composer({
  value,
  onChange,
  onSend,
  onCancel,
  canSend,
  running,
  status,
  meta,
  onTextareaReady,
  onFormReady,
  autoFocus = false,
}: ComposerProps) {
  const textareaRef = useRef<HTMLTextAreaElement | null>(null)
  const setTextareaRef = useCallback(
    (element: HTMLTextAreaElement | null) => {
      textareaRef.current = element
      onTextareaReady?.(element)
    },
    [onTextareaReady],
  )

  useLayoutEffect(() => {
    const element = textareaRef.current
    if (!element) return
    if (element.scrollHeight <= 0) return
    element.style.height = 'auto'
    const computed = window.getComputedStyle(element)
    const parsed = Number.parseFloat(computed.lineHeight)
    const lineHeight = Number.isFinite(parsed) && parsed > 0
      ? parsed
      : FALLBACK_LINE_HEIGHT
    const maxHeight = lineHeight * MAX_ROWS
    element.style.height = `${Math.min(element.scrollHeight, maxHeight)}px`
    element.style.overflowY = element.scrollHeight > maxHeight ? 'auto' : 'hidden'
  }, [value])

  const closed = status === 'closed'
  const empty = value.trim().length === 0
  const inputDisabled = closed || (!canSend && !running)
  const sendDisabled = closed || running || !canSend || empty

  function submit(): void {
    if (sendDisabled) return
    onSend(value)
  }

  function handleKeyDown(event: KeyboardEvent<HTMLTextAreaElement>): void {
    if (event.key === 'Escape') {
      if (running) {
        event.preventDefault()
        onCancel()
      }
      return
    }

    if (event.key !== 'Enter') return
    // An active IME composition owns Enter; never send mid-composition.
    if (event.nativeEvent.isComposing) return
    if (event.shiftKey) return

    event.preventDefault()
    if (event.metaKey || event.ctrlKey || !running) submit()
  }

  const placeholder = closed
    ? '会话已关闭'
    : !canSend && !running
      ? '等待会话就绪…'
      : '描述你想完成的任务…'

  const showCount = value.length > MAX_MESSAGE_CHARS * 0.8

  return (
    <form
      ref={onFormReady}
      className={`chat-composer ${closed ? 'chat-composer-closed' : ''}`}
      onSubmit={(event) => {
        event.preventDefault()
        submit()
      }}
    >
      <div className="chat-composer-box">
        <label className="sr-only" htmlFor="chat-composer-input">
          消息输入
        </label>
        <textarea
          id="chat-composer-input"
          ref={setTextareaRef}
          className="chat-composer-input"
          value={value}
          rows={MIN_ROWS}
          maxLength={MAX_MESSAGE_CHARS}
          placeholder={placeholder}
          disabled={inputDisabled}
          autoFocus={autoFocus}
          onChange={(event) => onChange(event.target.value)}
          onKeyDown={handleKeyDown}
        />

        <div className="chat-composer-bar">
          <div className="chat-composer-tools">
            <button
              type="button"
              className="chat-composer-icon-button"
              aria-label="添加附件（即将支持）"
              title="附件暂不支持"
              disabled
            >
              <IconPaperclip />
            </button>

            <span className="chat-composer-divider" aria-hidden="true" />

            <span
              className="chat-composer-meta"
              title={`${meta.providerLabel} · ${meta.modelLabel}`}
            >
              {meta.providerLabel.length > 0 && (
                <span className="chat-composer-provider">{meta.providerLabel}</span>
              )}
              {meta.providerLabel.length > 0 && meta.modelLabel.length > 0 && (
                <span className="chat-composer-sep" aria-hidden="true">/</span>
              )}
              {meta.modelLabel.length > 0 && (
                <span className="chat-composer-model">{meta.modelLabel}</span>
              )}
            </span>

            {showCount && (
              <span className="chat-composer-count">
                {value.length} / {MAX_MESSAGE_CHARS}
              </span>
            )}
          </div>

          <div className="chat-composer-actions">
            {meta.approvalLabel.length > 0 && (
              <span className="chat-approval-chip" title="写入与命令执行需要审批">
                <IconShield />
                <span>{meta.approvalLabel}</span>
              </span>
            )}
            {running ? (
              <button
                type="button"
                className="chat-send-button chat-send-button-stop"
                aria-label="取消运行"
                title="取消运行 (Esc)"
                onClick={onCancel}
              >
                <IconStop />
              </button>
            ) : (
              <button
                type="submit"
                className="chat-send-button"
                aria-label="发送消息"
                title="发送 (Enter)"
                disabled={sendDisabled}
              >
                <IconArrowUp />
              </button>
            )}
          </div>
        </div>
      </div>

      <p className="chat-composer-hint" aria-hidden="true">
        Enter 发送 · Shift+Enter 换行 · Esc 取消运行
      </p>
    </form>
  )
}
