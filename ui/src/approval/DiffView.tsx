import { useMemo } from 'react'
import { cn } from '../components/lib/utils'
import { parseUnifiedDiff, type DiffLineKind } from './diff'

interface DiffViewProps {
  diff: string
}

const DIFF_LINE_CLASS: Record<DiffLineKind, string> = {
  add: 'bg-diff-added/15 text-diff-added',
  remove: 'bg-diff-removed/15 text-diff-removed',
  hunk: 'bg-progress-surface text-progress-surface-foreground',
  meta: 'text-foreground-subtlest',
  context: 'text-foreground-subtle',
}

/** Read-only unified diff preview with add/remove/context colouring. */
export function DiffView({ diff }: DiffViewProps) {
  const lines = useMemo(() => parseUnifiedDiff(diff), [diff])

  if (lines.length === 0) {
    return (
      <p className="approval-diff-empty rounded-md border border-dashed border-border px-2.5 py-2 text-ui-sm text-foreground-subtle">
        （无差异内容）
      </p>
    )
  }

  return (
    <pre
      className="approval-diff m-0 max-h-80 overflow-auto rounded-md border border-border bg-background py-1 font-mono text-ui-sm leading-relaxed focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-input-border-focused"
      aria-label="unified diff 预览"
      tabIndex={0}
    >
      <code className="block min-w-max">
        {lines.map((line, index) => (
          <span
            key={`${index}:${line.text}`}
            className={cn(
              'approval-diff-line block whitespace-pre px-2.5',
              `approval-diff-${line.kind}`,
              DIFF_LINE_CLASS[line.kind],
            )}
            data-diff-kind={line.kind}
          >
            {line.text}
            {'\n'}
          </span>
        ))}
      </code>
    </pre>
  )
}
