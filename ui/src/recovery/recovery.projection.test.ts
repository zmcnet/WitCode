import { describe, expect, it, vi } from 'vitest'
import {
  createProjectionClient,
  type ProjectionState,
} from '../lib/projection'

function makeState(overrides: Partial<ProjectionState> = {}): ProjectionState {
  return {
    session_id: 'session-1',
    status: 'idle',
    messages: [],
    inbox: [],
    last_seq: 5,
    ...overrides,
  }
}

describe('projection recovery field', () => {
  it('parses a recovery notice from a snapshot', () => {
    const client = createProjectionClient()
    client.applyMessage({
      type: 'snapshot',
      gen: 1,
      rev: 0,
      state: makeState({
        recovery: {
          interrupted: true,
          epoch: 2,
          note: 'resumed from seq 4',
        },
      }),
    })

    expect(client.getView().state?.recovery).toEqual({
      interrupted: true,
      epoch: 2,
      note: 'resumed from seq 4',
    })
  })

  it('keeps recovery absent for untouched sessions and old cores', () => {
    const client = createProjectionClient()
    client.applyMessage({
      type: 'snapshot',
      gen: 1,
      rev: 0,
      state: makeState(),
    })

    expect(client.getView().state?.recovery).toBeUndefined()
    expect(client.getView().status).toBe('ready')
  })

  it('applies a recovery notice added by a delta', () => {
    const client = createProjectionClient()
    client.applyMessage({
      type: 'snapshot',
      gen: 1,
      rev: 0,
      state: makeState(),
    })

    client.applyMessage({
      type: 'delta',
      gen: 1,
      base_rev: 0,
      patch: [
        {
          op: 'add',
          path: '/recovery',
          value: { interrupted: true, epoch: 1, note: 'tool call interrupted' },
        },
        { op: 'replace', path: '/last_seq', value: 6 },
      ],
    })

    expect(client.getView().rev).toBe(1)
    expect(client.getView().state?.recovery).toEqual({
      interrupted: true,
      epoch: 1,
      note: 'tool call interrupted',
    })
  })

  it('resyncs on a malformed recovery notice instead of rendering it', () => {
    const onResync = vi.fn()
    const client = createProjectionClient({ onResync })

    client.applyMessage({
      type: 'snapshot',
      gen: 1,
      rev: 0,
      state: {
        ...makeState(),
        recovery: { interrupted: true, epoch: 'two', note: 42 },
      },
    })

    expect(client.getView().status).toBe('resync_required')
    expect(client.getView().resyncReason).toBe('decode_error')
    expect(onResync).toHaveBeenCalledTimes(1)
  })
})
