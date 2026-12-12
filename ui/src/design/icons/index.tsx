import { IconBase } from './IconBase'
import type { IconProps } from './IconBase'

export { IconBase }
export type { IconProps }

/* Shell and navigation --------------------------------------------------- */

export function IconSidebar(props: IconProps) {
  return (
    <IconBase {...props}>
      <rect x="3" y="3.5" width="14" height="13" rx="2.5" />
      <path d="M7.5 3.5v13" />
    </IconBase>
  )
}

export function IconPanel(props: IconProps) {
  return (
    <IconBase {...props}>
      <rect x="3" y="3.5" width="14" height="13" rx="2.5" />
      <path d="M12.5 3.5v13" />
    </IconBase>
  )
}

export function IconSettings(props: IconProps) {
  return (
    <IconBase {...props}>
      <path d="M8.6 3.4h2.8l.4 1.5h1.1l1.1-1.1 2 2-1.1 1.1v1.1l1.5.4v2.8l-1.5.4v1.1l1.1 1.1-2 2-1.1-1.1h-1.1l-.4 1.5H8.6l-.4-1.5H7.1l-1.1 1.1-2-2 1.1-1.1v-1.1l-1.5-.4V8.4l1.5-.4V6.9L4 5.8l2-2 1.1 1.1h1.1l.4-1.5Z" />
      <circle cx="10" cy="10" r="2.2" />
    </IconBase>
  )
}

export function IconSession(props: IconProps) {
  return (
    <IconBase {...props}>
      <path d="M4 5.5c0-1 .8-1.8 1.8-1.8h8.4c1 0 1.8.8 1.8 1.8v5.4c0 1-.8 1.8-1.8 1.8H9l-3.6 2.6v-2.6H5.8c-1 0-1.8-.8-1.8-1.8V5.5Z" />
      <path d="M7 8h6M7 10.5h4" />
    </IconBase>
  )
}

export function IconActivity(props: IconProps) {
  return (
    <IconBase {...props}>
      <path d="M3 10h3l2-4.5 4 9 2-4.5h3" />
    </IconBase>
  )
}

export function IconApproval(props: IconProps) {
  return (
    <IconBase {...props}>
      <path d="M10 3.2 15.5 5v4.5c0 3.4-2.2 6.2-5.5 7.3-3.3-1.1-5.5-3.9-5.5-7.3V5L10 3.2Z" />
      <path d="m7.6 10 1.7 1.7 3.3-3.4" />
    </IconBase>
  )
}

export function IconPartner(props: IconProps) {
  return (
    <IconBase {...props}>
      <circle cx="7.5" cy="7" r="2.5" />
      <path d="M3.5 16c.4-2.8 2-4.5 4-4.5s3.6 1.7 4 4.5" />
      <circle cx="14" cy="7.5" r="2" />
      <path d="M13 11.8c2 0 3.3 1.5 3.7 3.7" />
    </IconBase>
  )
}

export function IconMemory(props: IconProps) {
  return (
    <IconBase {...props}>
      <ellipse cx="10" cy="5.5" rx="5.5" ry="2.2" />
      <path d="M4.5 5.5v9c0 1.2 2.5 2.2 5.5 2.2s5.5-1 5.5-2.2v-9" />
      <path d="M4.5 10c0 1.2 2.5 2.2 5.5 2.2s5.5-1 5.5-2.2" />
    </IconBase>
  )
}

export function IconPlugin(props: IconProps) {
  return (
    <IconBase {...props}>
      <path d="M4.5 4.5h4v1.6a1.5 1.5 0 1 0 3 0V4.5h4v4h-1.6a1.5 1.5 0 1 0 0 3h1.6v4h-4v-1.6a1.5 1.5 0 1 0-3 0v1.6h-4v-4h1.6a1.5 1.5 0 1 0 0-3H4.5v-4Z" />
    </IconBase>
  )
}

export function IconRuntime(props: IconProps) {
  return (
    <IconBase {...props}>
      <rect x="5.5" y="5.5" width="9" height="9" rx="1.6" />
      <rect x="8" y="8" width="4" height="4" rx="0.8" />
      <path d="M8 3.5v2M12 3.5v2M8 14.5v2M12 14.5v2M3.5 8h2M3.5 12h2M14.5 8h2M14.5 12h2" />
    </IconBase>
  )
}

/* Composer --------------------------------------------------------------- */

export function IconSend(props: IconProps) {
  return (
    <IconBase {...props}>
      <path d="M10 16V4.5" />
      <path d="M5.5 9 10 4.5 14.5 9" />
    </IconBase>
  )
}

export function IconStop(props: IconProps) {
  return (
    <IconBase {...props}>
      <rect x="5.5" y="5.5" width="9" height="9" rx="2" fill="currentColor" stroke="none" />
    </IconBase>
  )
}

/* Actions ---------------------------------------------------------------- */

export function IconCopy(props: IconProps) {
  return (
    <IconBase {...props}>
      <rect x="7" y="7" width="9" height="9" rx="1.6" />
      <path d="M13 7V5.6c0-.9-.7-1.6-1.6-1.6H5.6C4.7 4 4 4.7 4 5.6v5.8c0 .9.7 1.6 1.6 1.6H7" />
    </IconBase>
  )
}

export function IconExpand(props: IconProps) {
  return (
    <IconBase {...props}>
      <path d="M11.5 4.5h4v4M15.5 4.5l-5 5M8.5 15.5h-4v-4M4.5 15.5l5-5" />
    </IconBase>
  )
}

export function IconClose(props: IconProps) {
  return (
    <IconBase {...props}>
      <path d="m6 6 8 8M14 6l-8 8" />
    </IconBase>
  )
}

export function IconPlus(props: IconProps) {
  return (
    <IconBase {...props}>
      <path d="M10 4.5v11M4.5 10h11" />
    </IconBase>
  )
}

export function IconSearch(props: IconProps) {
  return (
    <IconBase {...props}>
      <circle cx="9" cy="9" r="4.8" />
      <path d="m12.6 12.6 3.4 3.4" />
    </IconBase>
  )
}

export function IconRefresh(props: IconProps) {
  return (
    <IconBase {...props}>
      <path d="M15.5 8a5.5 5.5 0 1 0 .7 4.4" />
      <path d="M15.5 4.5V8H12" />
    </IconBase>
  )
}

export function IconCheck(props: IconProps) {
  return (
    <IconBase {...props}>
      <path d="m4.5 10.5 3.5 3.5 7.5-8" />
    </IconBase>
  )
}

export function IconWarning(props: IconProps) {
  return (
    <IconBase {...props}>
      <path d="M10 3.6 17 16H3L10 3.6Z" />
      <path d="M10 8v3.5M10 13.6v.1" />
    </IconBase>
  )
}

export function IconInfo(props: IconProps) {
  return (
    <IconBase {...props}>
      <circle cx="10" cy="10" r="7" />
      <path d="M10 9v4M10 6.8v.1" />
    </IconBase>
  )
}

export function IconTrash(props: IconProps) {
  return (
    <IconBase {...props}>
      <path d="M4.5 6.5h11M8 3.8h4M6.5 6.5l.7 9.2c0 .6.5 1 1.1 1h3.4c.6 0 1.1-.4 1.1-1l.7-9.2" />
      <path d="M8.5 9.5v4M11.5 9.5v4" />
    </IconBase>
  )
}

export function IconMore(props: IconProps) {
  return (
    <IconBase {...props}>
      <circle cx="5" cy="10" r="1.2" fill="currentColor" stroke="none" />
      <circle cx="10" cy="10" r="1.2" fill="currentColor" stroke="none" />
      <circle cx="15" cy="10" r="1.2" fill="currentColor" stroke="none" />
    </IconBase>
  )
}

export function IconExternal(props: IconProps) {
  return (
    <IconBase {...props}>
      <path d="M11 4.5h4.5V9M15.5 4.5 9 11" />
      <path d="M14 12.5v2.2c0 1-.8 1.8-1.8 1.8H4.8c-1 0-1.8-.8-1.8-1.8V7.8C3 6.8 3.8 6 4.8 6H7" />
    </IconBase>
  )
}

/* Disclosure ------------------------------------------------------------- */

export function IconChevronDown(props: IconProps) {
  return (
    <IconBase {...props}>
      <path d="m5.5 7.5 4.5 4.5 4.5-4.5" />
    </IconBase>
  )
}

export function IconChevronUp(props: IconProps) {
  return (
    <IconBase {...props}>
      <path d="m5.5 12.5 4.5-4.5 4.5 4.5" />
    </IconBase>
  )
}

export function IconChevronLeft(props: IconProps) {
  return (
    <IconBase {...props}>
      <path d="m12.5 5.5-4.5 4.5 4.5 4.5" />
    </IconBase>
  )
}

export function IconChevronRight(props: IconProps) {
  return (
    <IconBase {...props}>
      <path d="m7.5 5.5 4.5 4.5-4.5 4.5" />
    </IconBase>
  )
}

/* Domain glyphs ---------------------------------------------------------- */

export function IconTerminal(props: IconProps) {
  return (
    <IconBase {...props}>
      <rect x="3" y="4" width="14" height="12" rx="2" />
      <path d="m6.5 8 2.2 2.2-2.2 2.2M10.5 12.5h3" />
    </IconBase>
  )
}

export function IconFolder(props: IconProps) {
  return (
    <IconBase {...props}>
      <path d="M3.5 6.5c0-.8.7-1.5 1.5-1.5h3l1.5 2h5.5c.8 0 1.5.7 1.5 1.5v5.5c0 .8-.7 1.5-1.5 1.5H5c-.8 0-1.5-.7-1.5-1.5V6.5Z" />
    </IconBase>
  )
}

export function IconFile(props: IconProps) {
  return (
    <IconBase {...props}>
      <path d="M6 3.5h5l3.5 3.5v9.5H6V3.5Z" />
      <path d="M11 3.5V7h3.5M8.5 10h3M8.5 12.5h3" />
    </IconBase>
  )
}

export function IconSpark(props: IconProps) {
  return (
    <IconBase {...props}>
      <path d="M10 3.5c.5 3.4 1.6 4.5 5 5-3.4.5-4.5 1.6-5 5-.5-3.4-1.6-4.5-5-5 3.4-.5 4.5-1.6 5-5Z" />
    </IconBase>
  )
}

export function IconUser(props: IconProps) {
  return (
    <IconBase {...props}>
      <circle cx="10" cy="7" r="3" />
      <path d="M4.5 16.5c.5-3 2.6-4.8 5.5-4.8s5 1.8 5.5 4.8" />
    </IconBase>
  )
}
