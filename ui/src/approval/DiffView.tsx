import { useMemo } from 'react'
import { parseUnifiedDiff } from './diff'

interface DiffViewProps {
  diff: string
}

/** Read-only unified diff preview with add/remove/context colouring. */
export function DiffView({ diff }: DiffViewProps) {
  const lines = useMemo(() => parseUnifiedDiff(diff), [diff])

  if (lines.length === 0) {
    return <p className="approval-diff-empty">（无差异内容）</p>
  }

  return (
    <pre
      className="approval-diff"
      aria-label="unified diff 预览"
      tabIndex={0}
    >
      <code>
        {lines.map((line, index) => (
          <span
            key={`${index}:${line.text}`}
            className={`approval-diff-line approval-diff-${line.kind}`}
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
