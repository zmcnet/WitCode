import type { SessionSummary, SessionUsage } from '../app-shell/types'
import { createProjectionTransport } from '../lib/tauri'

export interface SettingsSessionDataApi {
  readonly mode: 'tauri' | 'mock'
  listSessions: () => Promise<SessionSummary[]>
  fetchUsage: (sessionId: string) => Promise<SessionUsage>
}

/**
 * Read-only session data for the settings pages. It reuses the projection
 * transport (Tauri commands or the browser mock) without starting a session.
 */
export function createSettingsSessionDataApi(): SettingsSessionDataApi {
  const transport = createProjectionTransport()
  return {
    mode: transport.mode,
    listSessions: () => transport.listSessions(),
    fetchUsage: (sessionId) => transport.fetchUsage(sessionId),
  }
}
