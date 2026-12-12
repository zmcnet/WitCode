import { describe, expect, it } from 'vitest'
import {
  EMPTY_GRANTS,
  grantPayload,
  needsConsent,
  normalizeGrants,
  normalizeIndexEntries,
  normalizeInstalledPlugin,
  normalizePluginHostCallResult,
  normalizePluginHostStatus,
  normalizeSlotContent,
  normalizeSlotViews,
  shortDigest,
  signatureLabelText,
} from './types'

describe('plugin view normalizers', () => {
  it('parses snake_case index documents and source records', () => {
    const entries = normalizeIndexEntries({
      version: 1,
      plugins: [
        {
          id: 'hello',
          name: 'Hello',
          version: '0.1.0',
          source: { kind: 'local', path: 'plugins/hello' },
          integrity: 'sha256:abc',
          consent_revision: 3,
          engines: { witcode: '^0.1.0' },
          tags: ['demo'],
        },
      ],
    })

    expect(entries).toHaveLength(1)
    expect(entries[0]).toMatchObject({
      id: 'hello',
      version: '0.1.0',
      enginesWitcode: '^0.1.0',
      consentRevision: 3,
      source: { kind: 'local', path: 'plugins/hello' },
    })
  })

  it('accepts a bare index array as well as { plugins }', () => {
    const entries = normalizeIndexEntries([
      { id: 'one', version: '0.1.0' },
      { id: '', version: '0.1.0' },
    ])
    expect(entries.map((entry) => entry.id)).toEqual(['one'])
  })

  it('fail-closes installed plugins without trust/enabled fields', () => {
    const plugin = normalizeInstalledPlugin({
      plugin_id: 'hello',
      version: '0.1.0',
      declaration_digest: 'sha256:abc',
      consent_revision: 2,
      consented_revision: 1,
      grants: {
        sessions_write: true,
        notifications: true,
      },
    })

    expect(plugin).not.toBeNull()
    expect(plugin?.trust).toBe('pending')
    expect(plugin?.enabled).toBe(false)
    expect(plugin?.consentRequired).toBe(true)
    expect(plugin?.grants.sessionsRead).toBe(true)
    expect(plugin?.grants.sessionsWrite).toBe(true)
    expect(plugin === null ? null : needsConsent(plugin)).toBe(true)
  })

  it('accepts trust objects and camelCase consent fields', () => {
    const plugin = normalizeInstalledPlugin({
      id: 'hello',
      trust: { state: 'trusted' },
      enabled: true,
      consentRevision: 2,
      consentedRevision: 2,
      grants: { sessions: { read: true } },
    })

    expect(plugin?.trust).toBe('trusted')
    expect(plugin?.consentRequired).toBe(false)
    expect(plugin?.grants.sessionsRead).toBe(true)
  })

  it('normalizes P18 signature metadata and fails closed on missing integrity', () => {
    const signed = normalizeInstalledPlugin({
      id: 'hello',
      signature: 'hmac:abc',
      signature_algorithm: 'hmac-sha256-local',
      signature_label: 'Verified',
      integrity_ok: true,
    })
    expect(signed).toMatchObject({
      signature: 'hmac:abc',
      signatureAlgorithm: 'hmac-sha256-local',
      signatureLabel: 'verified',
      integrityOk: true,
    })

    const legacy = normalizeInstalledPlugin({
      id: 'legacy',
      signatureLabel: null,
    })
    expect(legacy?.signature).toBeNull()
    expect(legacy?.signatureLabel).toBeNull()
    expect(legacy?.integrityOk).toBe(false)
    expect(signatureLabelText(legacy?.signatureLabel ?? null)).toBe(
      '无签名标签',
    )
    expect(signatureLabelText('official')).toBe('官方')
    expect(signatureLabelText('community')).toBe('社区')
    expect(signatureLabelText('audited-by-user')).toBe('audited-by-user')
  })

  it('normalizes slot views and content from camelCase or snake_case', () => {
    const slots = normalizeSlotViews([
      {
        slot_id: 'hello.card',
        plugin_id: 'hello',
        slot: 'main.sidebar',
        cardinality: 'many',
        scope: 'session',
        title: 'Hello',
      },
    ])
    expect(slots).toEqual([
      {
        id: 'hello.card',
        pluginId: 'hello',
        slot: 'main.sidebar',
        cardinality: 'many',
        scope: 'session',
        title: 'Hello',
      },
    ])

    expect(
      normalizeSlotContent({ pluginId: 'hello', markdown: '- item' }),
    ).toMatchObject({ pluginId: 'hello', markdown: '- item' })
  })

  it('emits grant payloads in both spellings', () => {
    const payload = grantPayload({
      ...EMPTY_GRANTS,
      sessionsFullAccess: true,
      mcp: true,
    })
    expect(payload.sessions_read).toBe(true)
    expect(payload.sessionsRead).toBe(true)
    expect(payload.sessions_full_access).toBe(true)
    expect(payload.sessionsFullAccess).toBe(true)
    expect(payload.ui_slots).toBe(false)
    expect(payload.uiSlots).toBe(false)
    expect(payload.mcp).toBe(true)
  })

  it('enforces the session tier chain when reading grants', () => {
    const grants = normalizeGrants({ sessions_full_access: true })
    expect(grants.sessionsRead).toBe(true)
    expect(grants.sessionsWrite).toBe(true)
  })

  it('shortens sha256 digests for display', () => {
    expect(shortDigest('sha256:abcdef1234567890')).toBe('abcdef123456…')
    expect(shortDigest('')).toBe('—')
  })

  it('marks installed plugins with extension.main as executable', () => {
    const plugin = normalizeInstalledPlugin({
      id: 'echo',
      enabled: true,
      extension: { main: 'bin/echo-host' },
    })
    expect(plugin?.executable).toBe(true)

    const declarative = normalizeInstalledPlugin({
      id: 'hello',
      extension: { contributes: {} },
    })
    expect(declarative?.executable).toBe(false)
  })

  it('normalizes snake_case host status with nested crash data', () => {
    const status = normalizePluginHostStatus({
      plugin_id: 'echo',
      trust_tier: 'executable_sandboxed',
      executable: true,
      state: 'Crashed',
      isolation_description: '独立子进程',
      last_crash: { at: '2026-12-07T09:00:00Z', exit_code: 101 },
      capabilities: [{ name: 'sessions.read' }, 'echo.ping', 'sessions.read'],
      sandbox_backend: 'windows-appcontainer',
    })

    expect(status).toMatchObject({
      pluginId: 'echo',
      trustTier: 'ExecutableSandboxed',
      executable: true,
      state: 'crashed',
      isolation: '独立子进程',
      lastCrashAt: '2026-12-07T09:00:00Z',
      lastExitCode: 101,
      capabilities: ['sessions.read', 'echo.ping'],
      sandbox: 'windows-appcontainer',
    })
  })

  it('accepts nested host status and fails closed for unknown tiers', () => {
    expect(
      normalizePluginHostStatus({
        pluginId: 'echo',
        status: { state: 'ready', capabilities: { 'echo.ping': {} } },
        trustTier: 'executable_sandboxed',
      }),
    ).toMatchObject({
      state: 'ready',
      capabilities: ['echo.ping'],
    })

    expect(
      normalizePluginHostStatus({ pluginId: 'mystery', state: 'weird' }),
    ).toMatchObject({
      trustTier: 'Unavailable',
      state: 'unavailable',
    })
  })

  it('normalizes call results and unwraps protocol errors', () => {
    expect(
      normalizePluginHostCallResult({
        request_id: 'req-1',
        ok: false,
        error: { code: 'Crashed', message: 'process exited' },
      }),
    ).toEqual({
      requestId: 'req-1',
      ok: false,
      payload: null,
      error: 'Crashed: process exited',
    })

    expect(
      normalizePluginHostCallResult({
        requestId: 'req-2',
        payload: { echo: true },
      }),
    ).toEqual({
      requestId: 'req-2',
      ok: true,
      payload: { echo: true },
      error: null,
    })
  })
})
