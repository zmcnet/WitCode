// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from 'vitest'
import { cleanup, fireEvent, render, screen } from '@testing-library/react'
import {
  Button,
  Card,
  CardContent,
  CardDescription,
  CardFooter,
  CardHeader,
  CardTitle,
  Chip,
  Divider,
  IconButton,
  Skeleton,
  Tabs,
  Tooltip,
  type TabItem,
} from './primitives'
import { IconSettings } from './icons'

afterEach(cleanup)

describe('Button', () => {
  it('renders its label and forwards clicks', () => {
    const onClick = vi.fn()
    render(<Button onClick={onClick}>保存</Button>)

    fireEvent.click(screen.getByRole('button', { name: '保存' }))

    expect(onClick).toHaveBeenCalledTimes(1)
  })

  it('keeps disabled and loading states observable', () => {
    const { rerender } = render(<Button disabled>保存</Button>)
    const disabledButton = screen.getByRole('button', { name: '保存' }) as HTMLButtonElement
    expect(disabledButton.disabled).toBe(true)

    rerender(<Button loading>保存</Button>)
    const loadingButton = screen.getByRole('button', { name: '保存' }) as HTMLButtonElement
    expect(loadingButton.disabled).toBe(true)
    expect(loadingButton.getAttribute('aria-busy')).toBe('true')
  })

  it('renders leading and trailing icons as decoration', () => {
    const { container } = render(
      <Button leadingIcon={<IconSettings />} trailingIcon={<IconSettings />}>
        设置
      </Button>,
    )

    expect(container.querySelectorAll('.wc-button-icon svg')).toHaveLength(2)
    expect(screen.getByRole('button', { name: '设置' })).toBeTruthy()
  })
})

describe('IconButton', () => {
  it('uses the label as its accessible name', () => {
    const onClick = vi.fn()
    render(
      <IconButton
        label="设置"
        icon={<IconSettings />}
        onClick={onClick}
      />,
    )

    const button = screen.getByRole('button', { name: '设置' })
    expect(button.getAttribute('aria-label')).toBe('设置')
    expect(button.querySelector('svg')).toBeTruthy()

    fireEvent.click(button)
    expect(onClick).toHaveBeenCalledTimes(1)
  })

  it('honors the disabled attribute', () => {
    render(<IconButton label="设置" icon={<IconSettings />} disabled />)
    const button = screen.getByRole('button', { name: '设置' }) as HTMLButtonElement
    expect(button.disabled).toBe(true)
  })
})

describe('Chip', () => {
  it('renders content and exposes an accessible remove action', () => {
    const onRemove = vi.fn()
    render(
      <Chip variant="accent" onRemove={onRemove}>
        运行中
      </Chip>,
    )

    expect(screen.getByText('运行中')).toBeTruthy()
    fireEvent.click(screen.getByRole('button', { name: '移除' }))
    expect(onRemove).toHaveBeenCalledTimes(1)
  })

  it('uses a custom remove label when provided', () => {
    render(
      <Chip onRemove={vi.fn()} removeLabel="删除标签">
        标签
      </Chip>,
    )
    expect(screen.getByRole('button', { name: '删除标签' })).toBeTruthy()
  })
})

describe('Card', () => {
  it('renders composed content and selection state', () => {
    const { container } = render(
      <Card padding="sm" selected>
        <CardHeader>
          <CardTitle>会话摘要</CardTitle>
          <CardDescription>最近一次运行</CardDescription>
        </CardHeader>
        <CardContent>内容</CardContent>
        <CardFooter>底部</CardFooter>
      </Card>,
    )

    const card = container.querySelector('.wc-card')
    expect(card?.getAttribute('data-selected')).toBe('true')
    expect(card?.classList.contains('wc-card--pad-sm')).toBe(true)
    expect(screen.getByText('会话摘要')).toBeTruthy()
    expect(screen.getByText('最近一次运行')).toBeTruthy()
    expect(screen.getByText('内容')).toBeTruthy()
    expect(screen.getByText('底部')).toBeTruthy()
  })
})

describe('Tabs', () => {
  const items: TabItem<'chat' | 'settings'>[] = [
    { value: 'chat', label: '对话' },
    { value: 'settings', label: '设置' },
  ]

  it('links tabs to panels and reports selection', () => {
    const onChange = vi.fn()
    render(
      <Tabs
        items={items}
        value="chat"
        onChange={onChange}
        label="视图"
        getPanelId={(value) => `panel-${value}`}
      />,
    )

    const chatTab = screen.getByRole('tab', { name: '对话' })
    const settingsTab = screen.getByRole('tab', { name: '设置' })
    expect(chatTab.getAttribute('aria-selected')).toBe('true')
    expect(chatTab.getAttribute('aria-controls')).toBe('panel-chat')
    expect(settingsTab.getAttribute('aria-selected')).toBe('false')

    fireEvent.click(settingsTab)
    expect(onChange).toHaveBeenCalledWith('settings')
  })

  it('moves focus and selection with arrow keys', () => {
    const onChange = vi.fn()
    render(<Tabs items={items} value="chat" onChange={onChange} label="视图" />)

    const chatTab = screen.getByRole('tab', { name: '对话' })
    const settingsTab = screen.getByRole('tab', { name: '设置' })

    fireEvent.keyDown(chatTab, { key: 'ArrowRight' })

    expect(onChange).toHaveBeenCalledWith('settings')
    expect(document.activeElement).toBe(settingsTab)
  })

  it('skips disabled tabs during keyboard navigation', () => {
    const onChange = vi.fn()
    const withDisabled: TabItem<'chat' | 'settings' | 'logs'>[] = [
      { value: 'chat', label: '对话' },
      { value: 'settings', label: '设置', disabled: true },
      { value: 'logs', label: '日志' },
    ]
    render(
      <Tabs
        items={withDisabled}
        value="chat"
        onChange={onChange}
        label="视图"
      />,
    )

    fireEvent.keyDown(screen.getByRole('tab', { name: '对话' }), {
      key: 'ArrowRight',
    })

    expect(onChange).toHaveBeenCalledWith('logs')
  })
})

describe('Tooltip', () => {
  it('wires the bubble to the anchor with aria-describedby', () => {
    render(
      <Tooltip content="打开设置">
        <button type="button">设置</button>
      </Tooltip>,
    )

    const button = screen.getByRole('button', { name: '设置' })
    const describedBy = button.getAttribute('aria-describedby')
    expect(describedBy).toBeTruthy()

    const bubble = describedBy ? document.getElementById(describedBy) : null
    expect(bubble?.getAttribute('role')).toBe('tooltip')
    expect(bubble?.textContent).toBe('打开设置')
  })

  it('renders only the anchor when disabled', () => {
    const { container } = render(
      <Tooltip content="打开设置" disabled>
        <button type="button">设置</button>
      </Tooltip>,
    )

    expect(container.querySelector('[role="tooltip"]')).toBeNull()
    expect(
      screen.getByRole('button', { name: '设置' }).getAttribute('aria-describedby'),
    ).toBeNull()
  })
})

describe('Skeleton', () => {
  it('renders a decorative placeholder with explicit dimensions', () => {
    const { container } = render(
      <Skeleton variant="text" width={120} height={12} />,
    )
    const skeleton = container.querySelector<HTMLElement>('.wc-skeleton')

    expect(skeleton?.getAttribute('aria-hidden')).toBe('true')
    expect(skeleton?.classList.contains('wc-skeleton--text')).toBe(true)
    expect(skeleton?.style.width).toBe('120px')
    expect(skeleton?.style.height).toBe('12px')
  })

  it('can disable the shimmer', () => {
    const { container } = render(<Skeleton animated={false} />)
    expect(
      container.querySelector('.wc-skeleton')?.classList.contains('wc-skeleton--static'),
    ).toBe(true)
  })
})

describe('Divider', () => {
  it('is decorative and hidden from assistive technology by default', () => {
    const { container } = render(<Divider />)
    const divider = container.firstElementChild

    expect(divider?.getAttribute('aria-hidden')).toBe('true')
    expect(screen.queryByRole('separator')).toBeNull()
  })

  it('exposes separator semantics when requested', () => {
    render(<Divider decorative={false} orientation="vertical" />)
    const separator = screen.getByRole('separator')

    expect(separator.getAttribute('aria-orientation')).toBe('vertical')
  })
})
