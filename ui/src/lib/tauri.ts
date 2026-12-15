/**
 * Tauri transport for the projection channel and H2 session queries.
 *
 * In a Tauri window it calls the registered commands. In plain `vite dev`
 * (`window.__TAURI_INTERNALS__` absent) it falls back to the in-memory mock so
 * the UI remains renderable and demonstrable.
 */
import { Channel, invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import type { SessionSummary, SessionUsage } from '../app-shell/types'
import { createMockTransport } from './mockTransport'
import type { UserIntent } from './projection'
import { STREAM_DELTA_EVENT, STREAM_END_EVENT } from './stream'
import {
  normalizeSessionList,
  normalizeSessionUsage,
  type ProjectionTransport,
} from './transport'

/** True only inside a Tauri webview (plain Vite dev has no internals object). */
export function hasTauriRuntime(): boolean {
  return typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window
}

function createTauriTransport(): ProjectionTransport {
  return {
    mode: 'tauri',

    open: (sessionId) =>
      sessionId === null
        ? invoke<unknown>('projection_open')
        : invoke<unknown>('projection_open', { sessionId }),

    fetchSnapshot: (sessionId) =>
      invoke<unknown>('projection_snapshot', { sessionId }),

    subscribe: async (sessionId, onMessage) => {
      const channel = new Channel<unknown>()
      channel.onmessage = (message) => {
        onMessage(message)
      }
      await invoke('projection_subscribe', { sessionId, channel })
      return () => {
        // Tauri has no unsubscribe command in P4; detaching the handler stops
        // local rendering and the channel is dropped with the window.
        channel.onmessage = () => {}
      }
    },

    submitIntent: (sessionId, intent: UserIntent) =>
      invoke<void>('submit_intent', { sessionId, intent }),

    listSessions: async (): Promise<SessionSummary[]> =>
      normalizeSessionList(await invoke<unknown>('session_list')),

    fetchUsage: async (sessionId): Promise<SessionUsage> =>
      normalizeSessionUsage(await invoke<unknown>('session_usage', { sessionId })),

    // Streaming deltas are emitted by the host on independent events (no new
    // Tauri command, so the ACL stays unchanged).
    subscribeStream: async (onDelta, onEnd) => {
      const unlistenDelta = await listen<unknown>(STREAM_DELTA_EVENT, (event) => {
        onDelta(event.payload)
      })
      let unlistenEnd: (() => void) | null = null
      try {
        unlistenEnd = await listen<unknown>(STREAM_END_EVENT, (event) => {
          onEnd(event.payload)
        })
      } catch (err) {
        unlistenDelta()
        throw err
      }
      return () => {
        unlistenDelta()
        unlistenEnd?.()
        unlistenEnd = null
      }
    },
  }
}

/** Selects the real Tauri channel or the browser mock. */
export function createProjectionTransport(): ProjectionTransport {
  return hasTauriRuntime() ? createTauriTransport() : createMockTransport()
}
