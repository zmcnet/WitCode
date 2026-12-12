// @vitest-environment jsdom
import { afterEach, describe, expect, it } from 'vitest'
import { cleanup, fireEvent, render, screen } from '@testing-library/react'
import { RecoveryBanner } from './RecoveryBanner'
import type { RecoveryNotice } from '../lib/projection'

const NOTICE: RecoveryNotice = {
  interrupted: true,
  epoch: 3,
  note: 'tool result missing',
}

afterEach(cleanup)

describe('RecoveryBanner', () => {
  it('renders epoch, note and the irreversible side-effect warning', () => {
    render(<RecoveryBanner recovery={NOTICE} />)

    expect(screen.getByText('上次运行中断，已恢复')).toBeTruthy()
    expect(screen.getByText(/恢复 epoch 3/)).toBeTruthy()
    expect(screen.getByText(/tool result missing/)).toBeTruthy()
    expect(screen.getByText(/文件未自动回滚/)).toBeTruthy()
    expect(screen.getByText(/副作用可能不可回滚/)).toBeTruthy()
  })

  it('can be dismissed without writing back to the projection', () => {
    render(<RecoveryBanner recovery={NOTICE} />)

    fireEvent.click(screen.getByRole('button', { name: '关闭恢复提示' }))

    expect(screen.queryByText('上次运行中断，已恢复')).toBeNull()
    expect(NOTICE).toEqual({
      interrupted: true,
      epoch: 3,
      note: 'tool result missing',
    })
  })

  it('renders nothing when there is no interrupted notice', () => {
    const { container } = render(
      <RecoveryBanner recovery={{ ...NOTICE, interrupted: false }} />,
    )
    expect(container.innerHTML).toBe('')

    const { container: empty } = render(<RecoveryBanner />)
    expect(empty.innerHTML).toBe('')
  })

  it('shows the banner again for a newer recovery epoch', () => {
    const { rerender } = render(<RecoveryBanner recovery={NOTICE} />)
    fireEvent.click(screen.getByRole('button', { name: '关闭恢复提示' }))
    expect(screen.queryByText('上次运行中断，已恢复')).toBeNull()

    rerender(
      <RecoveryBanner
        recovery={{ interrupted: true, epoch: 4, note: 'second resume' }}
      />,
    )

    expect(screen.getByText(/恢复 epoch 4/)).toBeTruthy()
    expect(screen.getByText(/second resume/)).toBeTruthy()
  })
})
