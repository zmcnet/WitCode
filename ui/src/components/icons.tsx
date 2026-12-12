/**
 * Hand-drawn UI glyphs for the conversation surface. They deliberately stay
 * primitive (paths + currentColor) so the chat never ships external icon
 * assets and the theme tokens keep working in both light and dark mode.
 */
import type { ReactNode, SVGProps } from 'react'

type IconProps = SVGProps<SVGSVGElement>

function Icon({ children, ...props }: IconProps & { children: ReactNode }) {
  return (
    <svg
      viewBox="0 0 20 20"
      width="16"
      height="16"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.6"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
      focusable="false"
      {...props}
    >
      {children}
    </svg>
  )
}

export function IconArrowUp(props: IconProps) {
  return (
    <Icon {...props}>
      <path d="M10 15.5V5m0 0L5.5 9.5M10 5l4.5 4.5" />
    </Icon>
  )
}

export function IconStop(props: IconProps) {
  return (
    <svg viewBox="0 0 20 20" width="14" height="14" aria-hidden="true" focusable="false" {...props}>
      <rect x="5" y="5" width="10" height="10" rx="2.5" fill="currentColor" />
    </svg>
  )
}

export function IconArrowDown(props: IconProps) {
  return (
    <Icon {...props}>
      <path d="M10 4.5V15m0 0 4.5-4.5M10 15l-4.5-4.5" />
    </Icon>
  )
}

export function IconChevron(props: IconProps) {
  return (
    <Icon {...props}>
      <path d="m8 5 5 5-5 5" />
    </Icon>
  )
}

export function IconCheck(props: IconProps) {
  return (
    <Icon {...props}>
      <path d="m5 10.5 3.2 3.2L15 6.8" />
    </Icon>
  )
}

export function IconX(props: IconProps) {
  return (
    <Icon {...props}>
      <path d="m6 6 8 8M14 6l-8 8" />
    </Icon>
  )
}

export function IconPause(props: IconProps) {
  return (
    <Icon {...props}>
      <path d="M7.5 6v8M12.5 6v8" />
    </Icon>
  )
}

export function IconAlert(props: IconProps) {
  return (
    <Icon {...props}>
      <path d="M10 3.6 17 15.5H3z" />
      <path d="M10 8v3.4M10 13.8v.2" />
    </Icon>
  )
}

export function IconDot(props: IconProps) {
  return (
    <svg viewBox="0 0 20 20" width="12" height="12" aria-hidden="true" focusable="false" {...props}>
      <circle cx="10" cy="10" r="3" fill="currentColor" />
    </svg>
  )
}

export function IconSpinner(props: IconProps) {
  return (
    <Icon {...props}>
      <path d="M10 3.2a6.8 6.8 0 1 1-6.8 6.8" />
    </Icon>
  )
}

export function IconWrench(props: IconProps) {
  return (
    <Icon {...props}>
      <path d="M12.4 3.6a4.2 4.2 0 0 0-4 6.1L3.8 14.3a1.4 1.4 0 0 0 2 2l4.6-4.6a4.2 4.2 0 0 0 6.1-4l-2.5 2.5-2.6-.7-.7-2.6z" />
    </Icon>
  )
}

export function IconTerminal(props: IconProps) {
  return (
    <Icon {...props}>
      <rect x="3" y="4.5" width="14" height="11" rx="2" />
      <path d="m6.5 8 2 2-2 2M10.5 12h3" />
    </Icon>
  )
}

export function IconFile(props: IconProps) {
  return (
    <Icon {...props}>
      <path d="M5 3.5h6l4 4v9H5z" />
      <path d="M11 3.5v4h4" />
    </Icon>
  )
}

export function IconSearch(props: IconProps) {
  return (
    <Icon {...props}>
      <circle cx="8.8" cy="8.8" r="4.3" />
      <path d="m12 12 4 4" />
    </Icon>
  )
}

export function IconShield(props: IconProps) {
  return (
    <Icon {...props}>
      <path d="M10 3.2 15.5 5v4.2c0 3.2-2.2 5.7-5.5 7.6-3.3-1.9-5.5-4.4-5.5-7.6V5z" />
      <path d="m7.5 9.8 1.7 1.7 3.4-3.4" />
    </Icon>
  )
}

export function IconPaperclip(props: IconProps) {
  return (
    <Icon {...props}>
      <path d="m12.8 6.2-5.3 5.3a1.9 1.9 0 0 0 2.7 2.7l5.6-5.6a3.2 3.2 0 0 0-4.5-4.5l-5.7 5.6a4.5 4.5 0 0 0 6.4 6.4l5-5" />
    </Icon>
  )
}

export function IconSpark(props: IconProps) {
  return (
    <Icon {...props}>
      <path d="M10 3.5 11.4 8l4.5 1.4-4.5 1.4L10 15.3l-1.4-4.5L4.1 9.4 8.6 8z" />
    </Icon>
  )
}
