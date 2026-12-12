import type { ReactNode } from 'react'

export interface CollapsibleSectionProps {
  open: boolean
  id: string
  className?: string
  children: ReactNode
  /** Extra class applied to the inner clipping element. */
  innerClassName?: string
}

/**
 * Height-animated disclosure driven by CSS grid rows. The body stays mounted so
 * closing is animated too; `aria-hidden`/`inert` keep the hidden content out of
 * the accessibility tree and tab order.
 */
export function CollapsibleSection({
  open,
  id,
  className,
  innerClassName,
  children,
}: CollapsibleSectionProps) {
  return (
    <div
      id={id}
      className={`ui-collapsible ${open ? 'ui-collapsible-open' : ''}${className ? ` ${className}` : ''}`}
      data-open={open ? 'true' : 'false'}
      aria-hidden={!open}
    >
      <div className={`ui-collapsible-inner${innerClassName ? ` ${innerClassName}` : ''}`} inert={!open}>
        {children}
      </div>
    </div>
  )
}
