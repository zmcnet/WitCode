// @vitest-environment jsdom
/**
 * P19 read-only Web shell: renders the snapshot, exposes only local
 * presentation controls, and never creates an input or mutation affordance.
 */
import { afterEach, describe, expect, it, vi } from 'vitest'
import { cleanup, fireEvent, render, screen, within } from '@testing-library/react'

import type { SharePayload } from './types'
import { WebShell } from './WebShell'

const TOKEN = 'b'.repeat(64)
const SESSION = '0199c0f0-0000-7000-8000-0000000000bb'

function payload(): SharePayload {
  return {
    sessionId: SESSION,
    title: '修复构建与测试',
    workspace: 'C:/work/witcode',
    status: 'idle',
    lastSeq: 12,
    executionLocation: '本机 · 只读',
    messages: [
      { role: 'user', content: '请检查构建' },
      { role: 'assistant', content: '已检查构建和测试。' },
      { role: 'tool', content: '命令输出：ok\n第二行输出' },
      { role: 'user', content: '再确认一下只读' },
      { role: 'assistant', content: '分享页没有输入框。' },
    ],
  }
}

function renderShell(overrides: Partial<SharePayload> = {}, width = 1440) {
  const data = { ...payload(), ...overrides }
  return render(
    <WebShell
      payload={data}
      theme="dark"
      onCycleTheme={vi.fn()}
      shareToken={TOKEN}
      initialViewportWidth={width}
      initialDetailsOpen
    />,
  )
}

afterEach(() => {
  cleanup()
})

describe('read-only Web shell', () => {
  it('renders the turn transcript, tool rows and session facts', () => {
    renderShell()

    expect(screen.getAllByText('请检查构建').length).toBeGreaterThan(0)
    expect(screen.getByText('已检查构建和测试。')).toBeTruthy()
    expect(screen.getAllByText('再确认一下只读').length).toBeGreaterThan(0)
    expect(screen.getAllByText(/本机 · 只读/).length).toBeGreaterThan(0)
    expect(screen.getAllByText('修复构建与测试').length).toBeGreaterThan(0)
    expect(screen.getAllByText('12').length).toBeGreaterThan(0)
    expect(screen.getByText('本回合 1 条工具结果')).toBeTruthy()
  })

  it('has no text input, form, send control, external link or mutation button', () => {
    renderShell()

    expect(screen.queryByRole('textbox')).toBeNull()
    expect(document.querySelector('input')).toBeNull()
    expect(document.querySelector('textarea')).toBeNull()
    expect(document.querySelector('form')).toBeNull()
    expect(screen.queryByRole('button', { name: /发送|提交|执行|运行/ })).toBeNull()
    expect(document.querySelectorAll('a[href^="http"]')).toHaveLength(0)
    // The only anchor is the internal skip link.
    expect(document.querySelectorAll('a')).toHaveLength(1)
  })

  it('expands tool output without leaving the snapshot', () => {
    renderShell()

    expect(screen.queryByText(/第二行输出/)).toBeNull()
    fireEvent.click(screen.getByRole('button', { name: /工具结果/ }))
    expect(screen.getByText(/第二行输出/)).toBeTruthy()
    expect(screen.getByRole('button', { name: /工具结果/ }).getAttribute('aria-expanded')).toBe(
      'true',
    )
  })

  it('opens one message in the details column', () => {
    renderShell()

    expect(screen.getByText('会话概览')).toBeTruthy()
    fireEvent.click(screen.getAllByRole('button', { name: '详情' })[0]!)

    const region = screen.getByRole('region', { name: '消息详情' })
    expect(within(region).getByText('请检查构建')).toBeTruthy()
    expect(within(region).getByText('#1')).toBeTruthy()
    fireEvent.click(screen.getByRole('button', { name: '返回概览' }))
    expect(screen.getByText('会话概览')).toBeTruthy()
  })

  it('collapses the sidebar to a rail and back', () => {
    renderShell()

    fireEvent.click(screen.getAllByRole('button', { name: '收起侧栏' })[0]!)
    expect(screen.getAllByRole('button', { name: '展开侧栏' }).length).toBeGreaterThan(0)
    expect(screen.queryByText('目录')).toBeNull()

    fireEvent.click(screen.getAllByRole('button', { name: '展开侧栏' })[0]!)
    expect(screen.getAllByRole('button', { name: '收起侧栏' }).length).toBeGreaterThan(0)
    expect(screen.getByText('目录')).toBeTruthy()
  })

  it('uses the drawer form on narrow screens and closes it with the scrim', () => {
    renderShell({}, 620)

    expect(screen.getByRole('button', { name: '打开导航' })).toBeTruthy()
    fireEvent.click(screen.getByRole('button', { name: '打开导航' }))
    expect(screen.getAllByRole('button', { name: '关闭导航' }).length).toBeGreaterThanOrEqual(2)

    fireEvent.click(screen.getAllByRole('button', { name: '关闭导航' }).at(-1)!)
    expect(screen.getByRole('button', { name: '打开导航' })).toBeTruthy()
  })

  it('renders an explicit empty state for an empty snapshot', () => {
    renderShell({ messages: [] })

    expect(screen.getByText('该会话暂无消息')).toBeTruthy()
    expect(screen.getByText('分享快照生成时还没有可审阅的内容。')).toBeTruthy()
    expect(screen.getByText('暂无用户消息')).toBeTruthy()
    expect(screen.queryByRole('textbox')).toBeNull()
  })
})
