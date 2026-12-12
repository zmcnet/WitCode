// @vitest-environment jsdom
import { afterEach, describe, expect, it } from 'vitest'
import { cleanup, render, screen } from '@testing-library/react'
import type { ComponentType } from 'react'
import {
  IconActivity,
  IconApproval,
  IconCheck,
  IconChevronDown,
  IconChevronLeft,
  IconChevronRight,
  IconChevronUp,
  IconClose,
  IconCopy,
  IconExpand,
  IconExternal,
  IconFile,
  IconFolder,
  IconInfo,
  IconMemory,
  IconMore,
  IconPanel,
  IconPartner,
  IconPlugin,
  IconPlus,
  IconRefresh,
  IconRuntime,
  IconSearch,
  IconSend,
  IconSession,
  IconSettings,
  IconSidebar,
  IconSpark,
  IconStop,
  IconTerminal,
  IconTrash,
  IconUser,
  IconWarning,
  type IconProps,
} from './index'

afterEach(cleanup)

type IconComponent = ComponentType<IconProps>

const ICONS: Array<{ name: string; Component: IconComponent }> = [
  { name: 'IconActivity', Component: IconActivity },
  { name: 'IconApproval', Component: IconApproval },
  { name: 'IconCheck', Component: IconCheck },
  { name: 'IconChevronDown', Component: IconChevronDown },
  { name: 'IconChevronLeft', Component: IconChevronLeft },
  { name: 'IconChevronRight', Component: IconChevronRight },
  { name: 'IconChevronUp', Component: IconChevronUp },
  { name: 'IconClose', Component: IconClose },
  { name: 'IconCopy', Component: IconCopy },
  { name: 'IconExpand', Component: IconExpand },
  { name: 'IconExternal', Component: IconExternal },
  { name: 'IconFile', Component: IconFile },
  { name: 'IconFolder', Component: IconFolder },
  { name: 'IconInfo', Component: IconInfo },
  { name: 'IconMemory', Component: IconMemory },
  { name: 'IconMore', Component: IconMore },
  { name: 'IconPanel', Component: IconPanel },
  { name: 'IconPartner', Component: IconPartner },
  { name: 'IconPlugin', Component: IconPlugin },
  { name: 'IconPlus', Component: IconPlus },
  { name: 'IconRefresh', Component: IconRefresh },
  { name: 'IconRuntime', Component: IconRuntime },
  { name: 'IconSearch', Component: IconSearch },
  { name: 'IconSend', Component: IconSend },
  { name: 'IconSession', Component: IconSession },
  { name: 'IconSettings', Component: IconSettings },
  { name: 'IconSidebar', Component: IconSidebar },
  { name: 'IconSpark', Component: IconSpark },
  { name: 'IconStop', Component: IconStop },
  { name: 'IconTerminal', Component: IconTerminal },
  { name: 'IconTrash', Component: IconTrash },
  { name: 'IconUser', Component: IconUser },
  { name: 'IconWarning', Component: IconWarning },
]

describe('icons', () => {
  it('renders every icon on the shared 20px grid with currentColor', () => {
    for (const { name, Component } of ICONS) {
      const { unmount } = render(<Component title={name} />)
      const svg = screen.getByRole('img', { name })

      expect(svg.getAttribute('viewBox')).toBe('0 0 20 20')
      expect(svg.getAttribute('width')).toBe('16')
      expect(svg.getAttribute('height')).toBe('16')
      expect(svg.getAttribute('stroke')).toBe('currentColor')
      unmount()
    }
  })

  it('supports an explicit size', () => {
    render(<IconSend size={20} title="发送" />)
    const svg = screen.getByRole('img', { name: '发送' })

    expect(svg.getAttribute('width')).toBe('20')
    expect(svg.getAttribute('height')).toBe('20')
  })

  it('is decorative by default', () => {
    const { container } = render(<IconSend />)
    const svg = container.querySelector('svg')

    expect(svg?.getAttribute('aria-hidden')).toBe('true')
    expect(svg?.getAttribute('role')).toBeNull()
  })
})
