import { useId } from 'react'
import { Textarea } from '../components/ui/textarea'
import type { ApprovalKind } from './types'

interface RejectionInputProps {
  value: string
  onChange: (value: string) => void
  kind: ApprovalKind
  disabled?: boolean
}

/**
 * Optional rejection reason. The text is fed back to the model by the host;
 * edit approvals additionally state that the file is left untouched.
 */
export function RejectionInput({
  value,
  onChange,
  kind,
  disabled = false,
}: RejectionInputProps) {
  const inputId = useId()
  const hintId = useId()

  return (
    <div className="approval-rejection flex min-w-0 flex-col gap-1.5">
      <label
        className="approval-field-label text-ui-xs font-medium text-foreground-subtlest"
        htmlFor={inputId}
      >
        拒绝理由（可选）
      </label>
      <Textarea
        id={inputId}
        className="approval-rejection-input min-h-16 resize-y rounded-lg border-input-border bg-background text-ui-base leading-relaxed placeholder:text-foreground-subtlest"
        value={value}
        rows={3}
        disabled={disabled}
        placeholder="说明拒绝原因，将回灌给模型…"
        aria-describedby={hintId}
        onChange={(event) => onChange(event.target.value)}
      />
      <p
        id={hintId}
        className="approval-hint text-ui-xs leading-relaxed text-foreground-subtlest"
      >
        留空时使用默认拒绝文案“已拒绝，不要重试”。
      </p>
      {kind === 'edit' && (
        <p className="approval-note approval-note-warn rounded-md border border-warning/30 bg-warning-surface px-2.5 py-2 text-ui-sm leading-relaxed text-warning-surface-foreground">
          文件未修改：拒绝后不会写入任何改动。
        </p>
      )}
    </div>
  )
}
