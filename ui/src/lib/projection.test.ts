import { describe, expect, it, vi } from 'vitest'
import {
  createProjectionClient,
  type Operation,
  type ProjectionMessage,
  type ProjectionState,
} from './projection'

function makeState(overrides: Partial<ProjectionState> = {}): ProjectionState {
  return {
    session_id: 'session-1',
    status: 'idle',
    messages: [{ id: 'm:0', role: 'user', content: 'hello' }],
    inbox: [],
    last_seq: 1,
    ...overrides,
  }
}

function snapshot(
  gen: number,
  rev: number,
  state: ProjectionState,
): ProjectionMessage {
  return { type: 'snapshot', gen, rev, state }
}

function delta(
  gen: number,
  baseRev: number,
  patch: Operation[],
): ProjectionMessage {
  return { type: 'delta', gen, base_rev: baseRev, patch }
}

describe('projection client', () => {
  it('starts idle and applies a snapshot wholesale', () => {
    const client = createProjectionClient()
    expect(client.getView().status).toBe('idle')
    expect(client.getView().state).toBeNull()

    client.applyMessage(snapshot(1, 4, makeState()))

    const view = client.getView()
    expect(view.status).toBe('ready')
    expect(view.gen).toBe(1)
    expect(view.rev).toBe(4)
    expect(view.resyncReason).toBeNull()
    expect(view.state?.session_id).toBe('session-1')
  })

  it('applies consecutive deltas, increments rev, and never mutates the old state', () => {
    const client = createProjectionClient()
    client.applyMessage(snapshot(1, 0, makeState()))
    const previous = client.getView().state

    client.applyMessage(
      delta(1, 0, [
        {
          op: 'add',
          path: '/messages/-',
          value: { id: 'm:1', role: 'assistant', content: 'hi' },
        },
        { op: 'replace', path: '/last_seq', value: 2 },
      ]),
    )
    client.applyMessage(
      delta(1, 1, [
        { op: 'replace', path: '/status', value: 'running' },
        { op: 'replace', path: '/last_seq', value: 3 },
      ]),
    )

    const view = client.getView()
    expect(view.rev).toBe(2)
    expect(view.state?.messages).toHaveLength(2)
    expect(view.state?.messages[1]?.content).toBe('hi')
    expect(view.state?.status).toBe('running')

    // Atomic apply: the previously published object is untouched.
    expect(previous?.messages).toHaveLength(1)
    expect(previous?.status).toBe('idle')
    expect(previous?.last_seq).toBe(1)
  })

  it('detects a lost delta via base_rev and resyncs without applying it', () => {
    const onResync = vi.fn()
    const client = createProjectionClient({ onResync })
    client.applyMessage(snapshot(1, 0, makeState()))
    client.applyMessage(
      delta(1, 0, [{ op: 'replace', path: '/last_seq', value: 2 }]),
    )

    // rev is 1; the next delta skips rev 1 and claims base_rev 2.
    client.applyMessage(
      delta(1, 2, [
        {
          op: 'add',
          path: '/messages/-',
          value: { id: 'm:9', role: 'user', content: 'lost' },
        },
      ]),
    )

    const view = client.getView()
    expect(view.status).toBe('resync_required')
    expect(view.state).toBeNull()
    expect(view.rev).toBeNull()
    expect(view.resyncReason).toBe('rev_gap')
    expect(onResync).toHaveBeenCalledTimes(1)
    expect(onResync).toHaveBeenCalledWith('rev_gap')
  })

  it('resyncs when an in-range patch cannot be applied', () => {
    const onResync = vi.fn()
    const client = createProjectionClient({ onResync })
    client.applyMessage(snapshot(1, 0, makeState()))

    client.applyMessage(
      delta(1, 0, [
        { op: 'replace', path: '/messages/9/content', value: 'nope' },
      ]),
    )

    expect(client.getView().status).toBe('resync_required')
    expect(client.getView().state).toBeNull()
    expect(client.getView().resyncReason).toBe('patch_invalid')
    expect(onResync).toHaveBeenCalledWith('patch_invalid')
  })

  it('resyncs on malformed delta payloads instead of guessing', () => {
    const onResync = vi.fn()
    const client = createProjectionClient({ onResync })
    client.applyMessage(snapshot(1, 0, makeState()))

    client.applyMessage({
      type: 'delta',
      gen: 1,
      base_rev: 0,
      patch: [{ op: 'frobnicate', path: '/status' }],
    })

    expect(client.getView().status).toBe('resync_required')
    expect(client.getView().resyncReason).toBe('decode_error')
    expect(onResync).toHaveBeenCalledTimes(1)
  })

  it('resyncs when the generation changes', () => {
    const onResync = vi.fn()
    const client = createProjectionClient({ onResync })
    client.applyMessage(snapshot(1, 3, makeState()))

    client.applyMessage(
      delta(2, 3, [{ op: 'replace', path: '/last_seq', value: 4 }]),
    )

    expect(client.getView().status).toBe('resync_required')
    expect(client.getView().resyncReason).toBe('gen_mismatch')
    expect(client.getView().state).toBeNull()
  })

  it('honours a server resync notice and keeps the reported generation', () => {
    const onResync = vi.fn()
    const client = createProjectionClient({ onResync })
    client.applyMessage(snapshot(1, 6, makeState()))

    client.applyMessage({
      type: 'resync_required',
      gen: 5,
      reason: 'events_lost',
    })

    const view = client.getView()
    expect(view.status).toBe('resync_required')
    expect(view.gen).toBe(5)
    expect(view.rev).toBeNull()
    expect(view.state).toBeNull()
    expect(onResync).toHaveBeenCalledWith('events_lost')
  })

  it('does not fire onResync repeatedly while already resyncing', () => {
    const onResync = vi.fn()
    const client = createProjectionClient({ onResync })
    client.applyMessage(snapshot(1, 0, makeState()))
    client.applyMessage(
      delta(1, 3, [{ op: 'replace', path: '/last_seq', value: 4 }]),
    )
    expect(onResync).toHaveBeenCalledTimes(1)

    client.applyMessage(
      delta(1, 3, [{ op: 'replace', path: '/last_seq', value: 5 }]),
    )
    client.applyMessage({
      type: 'resync_required',
      gen: 2,
      reason: 'still_waiting',
    })

    expect(onResync).toHaveBeenCalledTimes(1)
    expect(client.getView().status).toBe('resync_required')
    expect(client.getView().state).toBeNull()
  })

  it('recovers after a new snapshot and accepts deltas for the new generation', () => {
    const onResync = vi.fn()
    const client = createProjectionClient({ onResync })
    client.applyMessage(snapshot(1, 0, makeState()))
    client.applyMessage(
      delta(1, 5, [{ op: 'replace', path: '/last_seq', value: 6 }]),
    )
    expect(client.getView().status).toBe('resync_required')

    const recovered = makeState({
      session_id: 'session-2',
      messages: [
        { id: 'm:0', role: 'user', content: 'first' },
        { id: 'm:1', role: 'assistant', content: 'second' },
      ],
      last_seq: 8,
    })
    client.applyMessage(snapshot(2, 0, recovered))

    expect(client.getView().status).toBe('ready')
    expect(client.getView().gen).toBe(2)
    expect(client.getView().rev).toBe(0)
    expect(client.getView().state?.messages).toHaveLength(2)

    client.applyMessage(
      delta(2, 0, [
        {
          op: 'add',
          path: '/messages/-',
          value: { id: 'm:2', role: 'assistant', content: 'third' },
        },
      ]),
    )

    expect(client.getView().rev).toBe(1)
    expect(client.getView().state?.messages).toHaveLength(3)
    expect(onResync).toHaveBeenCalledTimes(1)
  })

  it('preserves the Rust null/empty message fields so delta paths stay valid', () => {
    const client = createProjectionClient()
    client.applyMessage(
      snapshot(
        1,
        0,
        makeState({
          messages: [
            {
              id: 'm:0',
              role: 'user',
              content: 'hello',
              tool_calls: [],
              tool_call_id: null,
            },
          ],
        }),
      ),
    )

    client.applyMessage(
      delta(1, 0, [
        { op: 'replace', path: '/messages/0/tool_call_id', value: 'c1' },
      ]),
    )

    expect(client.getView().status).toBe('ready')
    expect(client.getView().state?.messages[0]?.tool_call_id).toBe('c1')
  })

  it('accepts the bare Snapshot body returned by projection_open', () => {
    const client = createProjectionClient()
    client.applyMessage({ gen: 3, rev: 7, state: makeState() })

    expect(client.getView().status).toBe('ready')
    expect(client.getView().gen).toBe(3)
    expect(client.getView().rev).toBe(7)
  })

  it('accepts externally tagged serde variants defensively', () => {
    const client = createProjectionClient()
    client.applyMessage({ snapshot: { gen: 1, rev: 0, state: makeState() } })
    client.applyMessage({
      delta: {
        gen: 1,
        base_rev: 0,
        patch: [{ op: 'replace', path: '/status', value: 'running' }],
      },
    })

    expect(client.getView().status).toBe('ready')
    expect(client.getView().rev).toBe(1)
    expect(client.getView().state?.status).toBe('running')
  })

  it('rejects a snapshot whose state shape is invalid', () => {
    const onResync = vi.fn()
    const client = createProjectionClient({ onResync })

    client.applyMessage({
      type: 'snapshot',
      gen: 1,
      rev: 0,
      state: { ...makeState(), status: 'paused' },
    })

    expect(client.getView().status).toBe('resync_required')
    expect(client.getView().resyncReason).toBe('decode_error')
    expect(onResync).toHaveBeenCalledTimes(1)
  })
})
