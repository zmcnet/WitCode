/**
 * Compatibility shim for the P4 hook.
 *
 * The H2 shell uses `useSessionManager` directly; this wrapper keeps the old
 * single-view API working for any leftover import without duplicating boot
 * logic.
 */
import { useMemo } from 'react'
import type { ProjectionView } from './projection'
import { useSessionManager } from './sessionManager'
import type { TransportMode } from './transport'

export type ConnectionState = 'connecting' | 'connected' | 'resyncing' | 'error'

export interface UseProjectionResult {
  mode: TransportMode
  view: ProjectionView
  connection: ConnectionState
  error: string | null
  canSend: boolean
  sendMessage: (text: string) => Promise<void>
  cancelRun: () => Promise<void>
  resync: () => Promise<void>
}

/**
 * @deprecated Prefer `useSessionManager` in the H2 shell.
 */
export function useProjection(): UseProjectionResult {
  const manager = useSessionManager()
  const {
    mode,
    view,
    connection,
    error,
    canSend,
    sendMessage,
    cancelRun,
    resync,
  } = manager
  return useMemo(
    () => ({
      mode,
      view,
      connection,
      error,
      canSend,
      sendMessage,
      cancelRun,
      resync,
    }),
    [mode, view, connection, error, canSend, sendMessage, cancelRun, resync],
  )
}
