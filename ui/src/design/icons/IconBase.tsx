import type { ReactNode, SVGProps } from 'react'

/**
 * Base SVG contract for every design icon.
 *
 * Icons are decorative by default (`aria-hidden`), render at 16px, and paint
 * with `currentColor`. Pass `title` when the icon carries standalone meaning;
 * the title becomes the accessible name and role="img" is applied.
 */
export type IconProps = Omit<
  SVGProps<SVGSVGElement>,
  | 'width'
  | 'height'
  | 'viewBox'
  | 'fill'
  | 'stroke'
  | 'strokeWidth'
  | 'strokeLinecap'
  | 'strokeLinejoin'
  | 'color'
> & {
  size?: number | string
  title?: string
}

interface IconBaseProps extends IconProps {
  children: ReactNode
  filled?: boolean
}

export function IconBase({
  size = 16,
  title,
  children,
  filled = false,
  className,
  ...props
}: IconBaseProps) {
  return (
    <svg
      viewBox="0 0 20 20"
      width={size}
      height={size}
      fill={filled ? 'currentColor' : 'none'}
      stroke={filled ? 'none' : 'currentColor'}
      strokeWidth={filled ? undefined : 1.6}
      strokeLinecap={filled ? undefined : 'round'}
      strokeLinejoin={filled ? undefined : 'round'}
      role={title ? 'img' : undefined}
      aria-hidden={title ? undefined : true}
      focusable="false"
      className={className ? `wc-icon ${className}` : 'wc-icon'}
      {...props}
    >
      {title ? <title>{title}</title> : null}
      {children}
    </svg>
  )
}
