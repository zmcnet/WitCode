/**
 * WitCode-owned SVG marks and icons for the Web share.
 *
 * These are simple geometric drawings created for this page; nothing is copied
 * from the reference product's icon set or brand assets.
 */
import type { ReactNode } from 'react'

import type { ThemeChoice } from './webTheme'

export interface IconProps {
  size?: number
  className?: string
}

interface IconFrameProps extends IconProps {
  children: ReactNode
  viewBox?: string
}

function IconFrame({ size = 16, className, children, viewBox = '0 0 16 16' }: IconFrameProps) {
  return (
    <svg
      className={className}
      width={size}
      height={size}
      viewBox={viewBox}
      fill="none"
      stroke="currentColor"
      strokeWidth={1.5}
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
      focusable="false"
    >
      {children}
    </svg>
  )
}

/** Square brand mark with a bracket-style W, drawn in the accent colour. */
export function BrandMark({ size = 28, className }: IconProps) {
  return (
    <svg
      className={className}
      width={size}
      height={size}
      viewBox="0 0 32 32"
      role="img"
      aria-label="WitCode"
    >
      <rect x="2" y="2" width="28" height="28" rx="9" fill="var(--web-brand-mark, #4176e6)" />
      <path
        d="M8.5 10.5 12 21.5l4-7 4 7 3.5-11"
        fill="none"
        stroke="var(--web-brand-ink, #ffffff)"
        strokeWidth="2.2"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
    </svg>
  )
}

export function IconPanelLeft(props: IconProps) {
  return (
    <IconFrame {...props}>
      <rect x="2" y="3" width="12" height="10" rx="2" />
      <path d="M6.5 3v10" />
    </IconFrame>
  )
}

export function IconPanelRight(props: IconProps) {
  return (
    <IconFrame {...props}>
      <rect x="2" y="3" width="12" height="10" rx="2" />
      <path d="M9.5 3v10" />
    </IconFrame>
  )
}

export function IconLock(props: IconProps) {
  return (
    <IconFrame {...props}>
      <rect x="3.5" y="7" width="9" height="6.5" rx="1.6" />
      <path d="M5.5 7V5.5a2.5 2.5 0 0 1 5 0V7" />
      <circle cx="8" cy="10.2" r="0.9" fill="currentColor" stroke="none" />
    </IconFrame>
  )
}

export function IconChevronDown(props: IconProps) {
  return (
    <IconFrame {...props}>
      <path d="m4.5 6.5 3.5 3.5 3.5-3.5" />
    </IconFrame>
  )
}

export function IconClose(props: IconProps) {
  return (
    <IconFrame {...props}>
      <path d="m4 4 8 8M12 4l-8 8" />
    </IconFrame>
  )
}

export function IconArrowDown(props: IconProps) {
  return (
    <IconFrame {...props}>
      <path d="M8 3v9.5M4.5 9 8 12.5 11.5 9" />
    </IconFrame>
  )
}

export function IconFolder(props: IconProps) {
  return (
    <IconFrame {...props}>
      <path d="M2.5 5.5A1.5 1.5 0 0 1 4 4h2.1c.4 0 .8.18 1.06.5l.68.8c.26.32.66.5 1.06.5H12a1.5 1.5 0 0 1 1.5 1.5v3.2A1.5 1.5 0 0 1 12 12H4a1.5 1.5 0 0 1-1.5-1.5z" />
    </IconFrame>
  )
}

export function IconTool(props: IconProps) {
  return (
    <IconFrame {...props}>
      <path d="M10.8 2.8a3.2 3.2 0 0 0-3.9 4.1L2.8 11a1.4 1.4 0 0 0 2 2l4.1-4.1a3.2 3.2 0 0 0 4.1-3.9l-1.8 1.8-1.6-.6-.6-1.6z" />
    </IconFrame>
  )
}

export function IconSpark(props: IconProps) {
  return (
    <IconFrame {...props}>
      <path d="M8 2.5c.5 2.9 2.1 4.5 5 5-2.9.5-4.5 2.1-5 5-.5-2.9-2.1-4.5-5-5 2.9-.5 4.5-2.1 5-5Z" />
    </IconFrame>
  )
}

export function IconSun(props: IconProps) {
  return (
    <IconFrame {...props}>
      <circle cx="8" cy="8" r="2.6" />
      <path d="M8 1.8v1.4M8 12.8v1.4M1.8 8h1.4M12.8 8h1.4M3.6 3.6l1 1M11.4 11.4l1 1M12.4 3.6l-1 1M4.6 11.4l-1 1" />
    </IconFrame>
  )
}

export function IconMoon(props: IconProps) {
  return (
    <IconFrame {...props}>
      <path d="M12.8 9.6A5.2 5.2 0 0 1 6.4 3.2a5.2 5.2 0 1 0 6.4 6.4Z" />
    </IconFrame>
  )
}

export function IconSystem(props: IconProps) {
  return (
    <IconFrame {...props}>
      <rect x="2" y="3" width="12" height="8" rx="1.5" />
      <path d="M6 13h4M8 11v2" />
    </IconFrame>
  )
}

export function ThemeIcon({ choice }: { choice: ThemeChoice }) {
  if (choice === 'dark') return <IconMoon />
  if (choice === 'light') return <IconSun />
  return <IconSystem />
}
