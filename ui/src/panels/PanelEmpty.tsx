import type { ReactNode } from 'react'
import { Inbox } from 'lucide-react'
import { cn } from '../components/lib/utils'
import { hintClass, sectionTitleClass } from './fieldStyles'

export interface PanelEmptyProps {
  title: string
  hint: string
  /** Optional lucide icon; defaults to the ZCode inbox mark. */
  icon?: ReactNode
  className?: string
}

/**
 * Shared empty state for the side-panel tabs. Keeps the icon tile, title and
 * hint on the same rhythm as the panel cards so switching tabs does not make
 * the panel jump between different empty layouts.
 */
export function PanelEmpty({ title, hint, icon, className }: PanelEmptyProps) {
  return (
    <div
      className={cn(
        'panel-empty flex min-h-56 flex-col items-center justify-center gap-1.5 rounded-xl border border-dashed border-border px-4 py-8 text-center',
        className,
      )}
      role="status"
    >
      <span
        className="panel-empty-mark mb-1 flex size-10 items-center justify-center rounded-xl bg-surface text-foreground-subtle [&_svg]:size-4"
        aria-hidden="true"
      >
        {icon ?? <Inbox />}
      </span>
      <p className={cn('panel-empty-title', sectionTitleClass, 'justify-center')}>
        {title}
      </p>
      <p className={cn('panel-empty-hint max-w-60', hintClass)}>{hint}</p>
    </div>
  )
}
