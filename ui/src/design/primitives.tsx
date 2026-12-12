import { cloneElement, forwardRef, useId, useRef } from 'react'
import type {
  ButtonHTMLAttributes,
  CSSProperties,
  HTMLAttributes,
  KeyboardEvent,
  ReactElement,
  ReactNode,
} from 'react'
import './tokens.css'
import './primitives.css'

/**
 * Shared design primitives for the P19 surfaces.
 *
 * Every primitive is controlled and dependency-free: native elements keep
 * native attributes, focus is handled with `:focus-visible`, and disabled
 * states stay observable through the real `disabled` property.
 */

function cx(...parts: Array<string | false | null | undefined>): string {
  return parts.filter((part): part is string => Boolean(part)).join(' ')
}

/* Button ----------------------------------------------------------------- */

export type ButtonVariant = 'primary' | 'secondary' | 'ghost' | 'outline' | 'danger'
export type ButtonSize = 'sm' | 'md' | 'lg'

export interface ButtonProps extends ButtonHTMLAttributes<HTMLButtonElement> {
  variant?: ButtonVariant
  size?: ButtonSize
  loading?: boolean
  leadingIcon?: ReactNode
  trailingIcon?: ReactNode
  fullWidth?: boolean
}

export const Button = forwardRef<HTMLButtonElement, ButtonProps>(function Button(
  {
    variant = 'secondary',
    size = 'md',
    loading = false,
    leadingIcon,
    trailingIcon,
    fullWidth = false,
    className,
    disabled,
    type = 'button',
    children,
    ...rest
  },
  ref,
) {
  return (
    <button
      ref={ref}
      type={type}
      className={cx(
        'wc-button',
        `wc-button--${variant}`,
        `wc-button--${size}`,
        fullWidth && 'wc-button--full',
        className,
      )}
      disabled={disabled || loading}
      aria-busy={loading || undefined}
      data-loading={loading ? 'true' : undefined}
      {...rest}
    >
      {loading ? (
        <span className="wc-button-spinner" aria-hidden="true" />
      ) : leadingIcon ? (
        <span className="wc-button-icon" aria-hidden="true">
          {leadingIcon}
        </span>
      ) : null}
      {children != null ? <span className="wc-button-label">{children}</span> : null}
      {!loading && trailingIcon ? (
        <span className="wc-button-icon" aria-hidden="true">
          {trailingIcon}
        </span>
      ) : null}
    </button>
  )
})

/* IconButton ------------------------------------------------------------- */

export type IconButtonVariant = 'ghost' | 'outline' | 'danger'

export interface IconButtonProps
  extends Omit<ButtonHTMLAttributes<HTMLButtonElement>, 'aria-label'> {
  /** Accessible name; this primitive has no visible text. */
  label: string
  icon: ReactNode
  variant?: IconButtonVariant
  size?: ButtonSize
  loading?: boolean
}

export const IconButton = forwardRef<HTMLButtonElement, IconButtonProps>(function IconButton(
  {
    label,
    icon,
    variant = 'ghost',
    size = 'md',
    loading = false,
    className,
    disabled,
    type = 'button',
    ...rest
  },
  ref,
) {
  return (
    <button
      ref={ref}
      type={type}
      aria-label={label}
      className={cx(
        'wc-icon-button',
        `wc-icon-button--${variant}`,
        `wc-icon-button--${size}`,
        className,
      )}
      disabled={disabled || loading}
      aria-busy={loading || undefined}
      data-loading={loading ? 'true' : undefined}
      {...rest}
    >
      {loading ? (
        <span className="wc-button-spinner" aria-hidden="true" />
      ) : (
        <span className="wc-icon-button-icon" aria-hidden="true">
          {icon}
        </span>
      )}
    </button>
  )
})

/* Chip ------------------------------------------------------------------- */

export type ChipVariant = 'default' | 'accent' | 'success' | 'warning' | 'danger' | 'outline'

export interface ChipProps extends HTMLAttributes<HTMLSpanElement> {
  variant?: ChipVariant
  size?: 'sm' | 'md'
  icon?: ReactNode
  onRemove?: () => void
  /** Accessible name for the remove button; defaults to 移除. */
  removeLabel?: string
}

export function Chip({
  variant = 'default',
  size = 'sm',
  icon,
  onRemove,
  removeLabel = '移除',
  className,
  children,
  ...rest
}: ChipProps) {
  return (
    <span
      className={cx('wc-chip', `wc-chip--${variant}`, `wc-chip--${size}`, className)}
      {...rest}
    >
      {icon ? (
        <span className="wc-chip-icon" aria-hidden="true">
          {icon}
        </span>
      ) : null}
      <span className="wc-chip-label">{children}</span>
      {onRemove ? (
        <button
          type="button"
          className="wc-chip-remove"
          aria-label={removeLabel}
          onClick={onRemove}
        >
          <svg
            viewBox="0 0 10 10"
            width="10"
            height="10"
            fill="none"
            stroke="currentColor"
            strokeWidth="1.4"
            strokeLinecap="round"
            aria-hidden="true"
            focusable="false"
          >
            <path d="m2.5 2.5 5 5M7.5 2.5l-5 5" />
          </svg>
        </button>
      ) : null}
    </span>
  )
}

/* Card ------------------------------------------------------------------- */

export type CardVariant = 'default' | 'outline' | 'ghost' | 'elevated'
export type CardPadding = 'none' | 'sm' | 'md' | 'lg'

export interface CardProps extends HTMLAttributes<HTMLDivElement> {
  variant?: CardVariant
  padding?: CardPadding
  selected?: boolean
}

export const Card = forwardRef<HTMLDivElement, CardProps>(function Card(
  {
    variant = 'default',
    padding = 'md',
    selected = false,
    className,
    children,
    ...rest
  },
  ref,
) {
  return (
    <div
      ref={ref}
      className={cx('wc-card', `wc-card--${variant}`, `wc-card--pad-${padding}`, className)}
      data-variant={variant}
      data-selected={selected ? 'true' : undefined}
      {...rest}
    >
      {children}
    </div>
  )
})

export function CardHeader({ className, ...rest }: HTMLAttributes<HTMLDivElement>) {
  return <div className={cx('wc-card-header', className)} {...rest} />
}

export function CardTitle({ className, ...rest }: HTMLAttributes<HTMLDivElement>) {
  return <div className={cx('wc-card-title', className)} {...rest} />
}

export function CardDescription({ className, ...rest }: HTMLAttributes<HTMLDivElement>) {
  return <div className={cx('wc-card-description', className)} {...rest} />
}

export function CardContent({ className, ...rest }: HTMLAttributes<HTMLDivElement>) {
  return <div className={cx('wc-card-content', className)} {...rest} />
}

export function CardFooter({ className, ...rest }: HTMLAttributes<HTMLDivElement>) {
  return <div className={cx('wc-card-footer', className)} {...rest} />
}

/* Tabs ------------------------------------------------------------------- */

export interface TabItem<Value extends string = string> {
  value: Value
  label: ReactNode
  icon?: ReactNode
  badge?: ReactNode
  disabled?: boolean
}

export type TabsVariant = 'pill' | 'line'
export type TabsOrientation = 'horizontal' | 'vertical'

export interface TabsProps<Value extends string = string> {
  items: readonly TabItem<Value>[]
  value: Value
  onChange: (value: Value) => void
  /** Accessible name for the tab list. */
  label: string
  variant?: TabsVariant
  size?: 'sm' | 'md'
  orientation?: TabsOrientation
  className?: string
  /** Optional panel id resolver used for `aria-controls`. */
  getPanelId?: (value: Value) => string
}

/**
 * Controlled tabs with roving focus and arrow/Home/End keyboard navigation.
 * The component renders the tab list only; consumers own the matching
 * `role="tabpanel"` elements and may pass `getPanelId` to link them.
 */
export function Tabs<Value extends string = string>({
  items,
  value,
  onChange,
  label,
  variant = 'pill',
  size = 'md',
  orientation = 'horizontal',
  className,
  getPanelId,
}: TabsProps<Value>) {
  const listRef = useRef<HTMLDivElement>(null)

  function moveFocus(event: KeyboardEvent<HTMLButtonElement>, index: number): void {
    const enabled = items.flatMap((item, itemIndex) => (item.disabled ? [] : [itemIndex]))
    const current = enabled.indexOf(index)
    if (current === -1) return

    const previousKey = orientation === 'vertical' ? 'ArrowUp' : 'ArrowLeft'
    const nextKey = orientation === 'vertical' ? 'ArrowDown' : 'ArrowRight'

    let targetIndex: number | undefined
    if (event.key === nextKey) {
      targetIndex = enabled[(current + 1) % enabled.length]
    } else if (event.key === previousKey) {
      targetIndex = enabled[(current - 1 + enabled.length) % enabled.length]
    } else if (event.key === 'Home') {
      targetIndex = enabled[0]
    } else if (event.key === 'End') {
      targetIndex = enabled[enabled.length - 1]
    } else {
      return
    }

    if (targetIndex === undefined) return
    const targetItem = items[targetIndex]
    if (!targetItem) return

    event.preventDefault()
    const buttons = Array.from(
      listRef.current?.querySelectorAll<HTMLButtonElement>('[role="tab"]') ?? [],
    )
    buttons[targetIndex]?.focus()
    onChange(targetItem.value)
  }

  return (
    <div
      className={cx(
        'wc-tabs',
        `wc-tabs--${variant}`,
        `wc-tabs--${size}`,
        `wc-tabs--${orientation}`,
        className,
      )}
      data-variant={variant}
      data-size={size}
    >
      <div
        ref={listRef}
        role="tablist"
        aria-label={label}
        aria-orientation={orientation}
        className="wc-tabs-list"
      >
        {items.map((item, index) => {
          const selected = item.value === value
          return (
            <button
              key={item.value}
              type="button"
              role="tab"
              className="wc-tabs-tab"
              aria-selected={selected}
              aria-controls={getPanelId ? getPanelId(item.value) : undefined}
              tabIndex={selected ? 0 : -1}
              disabled={item.disabled}
              onClick={() => onChange(item.value)}
              onKeyDown={(event) => moveFocus(event, index)}
            >
              {item.icon ? (
                <span className="wc-tabs-tab-icon" aria-hidden="true">
                  {item.icon}
                </span>
              ) : null}
              <span className="wc-tabs-tab-label">{item.label}</span>
              {item.badge ? <span className="wc-tabs-tab-badge">{item.badge}</span> : null}
            </button>
          )
        })}
      </div>
    </div>
  )
}

/* Tooltip ---------------------------------------------------------------- */

export type TooltipSide = 'top' | 'bottom' | 'left' | 'right'

type TooltipAnchorProps = {
  'aria-describedby'?: string
}

export interface TooltipProps {
  content: ReactNode
  /** A single element; the tooltip wires `aria-describedby` onto it. */
  children: ReactElement<TooltipAnchorProps>
  side?: TooltipSide
  disabled?: boolean
  className?: string
}

export function Tooltip({
  content,
  children,
  side = 'top',
  disabled = false,
  className,
}: TooltipProps) {
  const id = useId()
  const childDescription = children.props['aria-describedby']
  const describedBy = [childDescription, id]
    .filter((part): part is string => Boolean(part))
    .join(' ')
  const anchor = disabled
    ? children
    : cloneElement(children, { 'aria-describedby': describedBy })

  return (
    <span
      className={cx('wc-tooltip', className)}
      data-side={side}
      data-disabled={disabled ? 'true' : undefined}
    >
      {anchor}
      {disabled ? null : (
        <span role="tooltip" id={id} className="wc-tooltip-bubble">
          {content}
        </span>
      )}
    </span>
  )
}

/* Skeleton --------------------------------------------------------------- */

export type SkeletonVariant = 'text' | 'block' | 'circle'

export interface SkeletonProps extends HTMLAttributes<HTMLSpanElement> {
  variant?: SkeletonVariant
  width?: CSSProperties['width']
  height?: CSSProperties['height']
  animated?: boolean
}

export function Skeleton({
  variant = 'block',
  width,
  height,
  animated = true,
  className,
  style,
  ...rest
}: SkeletonProps) {
  const mergedStyle: CSSProperties = { ...style }
  if (width !== undefined) mergedStyle.width = width
  if (height !== undefined) mergedStyle.height = height

  return (
    <span
      aria-hidden="true"
      className={cx(
        'wc-skeleton',
        `wc-skeleton--${variant}`,
        !animated && 'wc-skeleton--static',
        className,
      )}
      style={mergedStyle}
      {...rest}
    />
  )
}

/* Divider ---------------------------------------------------------------- */

export interface DividerProps extends HTMLAttributes<HTMLDivElement> {
  orientation?: 'horizontal' | 'vertical'
  decorative?: boolean
}

export function Divider({
  orientation = 'horizontal',
  decorative = true,
  className,
  ...rest
}: DividerProps) {
  return (
    <div
      role={decorative ? undefined : 'separator'}
      aria-orientation={decorative ? undefined : orientation}
      aria-hidden={decorative ? true : undefined}
      className={cx('wc-divider', `wc-divider--${orientation}`, className)}
      {...rest}
    />
  )
}
