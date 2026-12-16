import {
  useCallback,
  useLayoutEffect,
  useRef,
  type KeyboardEvent,
} from 'react'
import {
  ArrowUp,
  ChevronDown,
  Cpu,
  Paperclip,
  ShieldCheck,
  Square,
} from 'lucide-react'
import { cn } from '../components/lib/utils'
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
      className={cn(
        'chat-composer w-full flex-none pb-3 pt-1 md:pb-4',
        closed && 'chat-composer-closed',
      )}
      onSubmit={(event) => {
        event.preventDefault()
        submit()
      }}
    >
      <div className="mx-auto w-full max-w-4xl px-4 md:px-6">
        <div
          className={cn(
            'chat-composer-box rounded-2xl border border-border bg-card shadow-sm transition-[border-color,box-shadow] duration-150 focus-within:border-brand/40 focus-within:ring-2 focus-within:ring-brand/10',
            closed && 'opacity-70',
          )}
        >
          <textarea
            id="chat-composer-input"
            ref={setTextareaRef}
            className="chat-composer-input block w-full resize-none border-0 bg-transparent px-4 pb-1.5 pt-3.5 text-ui-base leading-6 text-foreground outline-none placeholder:text-foreground-subtlest focus-visible:outline-none disabled:cursor-not-allowed disabled:opacity-60"
            value={value}
            rows={MIN_ROWS}
            maxLength={MAX_MESSAGE_CHARS}
            placeholder={placeholder}
            aria-label="消息输入"
            disabled={inputDisabled}
            autoFocus={autoFocus}
            onChange={(event) => onChange(event.target.value)}
            onKeyDown={handleKeyDown}
          />

          <div className="chat-composer-bar flex items-center justify-between gap-2 px-2.5 pb-2.5 pt-0.5 md:px-3">
            <div className="chat-composer-tools flex min-w-0 flex-1 items-center gap-1.5">
              <button
                type="button"
                className="chat-composer-icon-button inline-flex size-7 shrink-0 items-center justify-center rounded-lg text-foreground-subtlest transition-colors hover:bg-hover hover:text-foreground disabled:pointer-events-none disabled:opacity-40"
                aria-label="添加附件（即将支持）"
                title="附件暂不支持"
                disabled
              >
                <Paperclip className="size-4" aria-hidden="true" />
              </button>

              <span
                className="chat-composer-divider h-4 w-px shrink-0 bg-border"
                aria-hidden="true"
              />

              <span
                className="chat-composer-meta inline-flex min-w-0 items-center gap-1.5 rounded-lg px-1.5 py-1 text-ui-sm text-foreground-subtle"
                title={`${meta.providerLabel} · ${meta.modelLabel}`}
              >
                <Cpu
                  className="size-3.5 shrink-0 text-foreground-subtlest"
                  aria-hidden="true"
                />
                {meta.providerLabel.length > 0 && (
                  <span className="chat-composer-provider max-w-32 truncate">
                    {meta.providerLabel}
                  </span>
                )}
                {meta.providerLabel.length > 0 && meta.modelLabel.length > 0 && (
                  <span
                    className="chat-composer-sep text-foreground-subtlest"
                    aria-hidden="true"
                  >
                    /
                  </span>
                )}
                {meta.modelLabel.length > 0 && (
                  <span className="chat-composer-model max-w-40 truncate font-medium text-foreground">
                    {meta.modelLabel}
                  </span>
                )}
                <ChevronDown
                  className="size-3 shrink-0 text-foreground-subtlest"
                  aria-hidden="true"
                />
              </span>

              {showCount && (
                <span className="chat-composer-count ml-1 shrink-0 font-mono text-ui-xs tabular-nums text-warning">
                  {value.length} / {MAX_MESSAGE_CHARS}
                </span>
              )}
            </div>

            <div className="chat-composer-actions flex shrink-0 items-center gap-2">
              {meta.approvalLabel.length > 0 && (
                <span
                  className="chat-approval-chip inline-flex shrink-0 items-center gap-1 rounded-lg border border-border bg-background px-2 py-1 text-ui-xs text-foreground-subtle"
                  title="写入与命令执行需要审批"
                >
                  <ShieldCheck
                    className="size-3.5 shrink-0 text-foreground-subtlest"
                    aria-hidden="true"
                  />
                  <span>{meta.approvalLabel}</span>
                </span>
              )}
              {running ? (
                <button
                  type="button"
                  className="chat-send-button chat-send-button-stop inline-flex size-8 shrink-0 items-center justify-center rounded-lg bg-destructive text-destructive-foreground transition-colors hover:bg-destructive/90 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-destructive/30"
                  aria-label="取消运行"
                  title="取消运行 (Esc)"
                  onClick={onCancel}
                >
                  <Square className="size-3.5 fill-current" aria-hidden="true" />
                </button>
              ) : (
                <button
                  type="submit"
                  className="chat-send-button inline-flex size-8 shrink-0 items-center justify-center rounded-lg bg-brand text-foreground-inverse transition-opacity hover:opacity-90 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-brand/30 disabled:cursor-not-allowed disabled:opacity-30"
                  aria-label="发送消息"
                  title="发送 (Enter)"
                  disabled={sendDisabled}
                >
                  <ArrowUp className="size-4" aria-hidden="true" />
                </button>
              )}
            </div>
          </div>
        </div>

        <p
          className="chat-composer-hint mt-1.5 px-1 text-ui-xs text-foreground-subtlest"
          aria-hidden="true"
        >
          Enter 发送 · Shift+Enter 换行 · Esc 取消运行
        </p>
      </div>
    </form>
  )
}
