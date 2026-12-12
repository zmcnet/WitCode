import { describe, expect, it } from 'vitest'
import {
  mergeTranscriptLines,
  normalizeDescriptorEntries,
  normalizeLaunchResult,
  normalizeResumeResult,
  normalizeRuntimeOutput,
  normalizeRuntimeSendResult,
  normalizeRuntimeSessions,
  normalizeRuntimeState,
  type RuntimeTranscriptLine,
} from './types'

describe('runtime descriptor normalization', () => {
  it('accepts nested camelCase and snake_case descriptors', () => {
    const entries = normalizeDescriptorEntries({
      descriptors: [
        {
          descriptor: {
            id: 'claude-code',
            display_name: 'Claude Code',
            tags: ['agent', 'agent', 'cli'],
            detect: {
              process_names: ['claude.exe'],
              env_hint: 'CLAUDE_CODE_ENTRYPOINT',
            },
            state_sources: ['hook', 'osc', 'hook'],
            capabilities: {
              can_prompt: true,
              can_resume: true,
              can_stream_transcript: true,
            },
            resume: { kind: 'id', argv_template: ['claude', '--resume', '{session_ref}'] },
            transcript: { adapter_id: 'claude-jsonl', format: 'jsonl', locate: 'derived' },
          },
          detected: true,
          detect_reason: 'found claude.exe',
        },
        {
          id: 'codex',
          displayName: 'Codex',
          tags: ['openai'],
          detected: false,
        },
      ],
    })

    expect(entries).toHaveLength(2)
    const claude = entries[0]
    expect(claude).toMatchObject({
      id: 'claude-code',
      displayName: 'Claude Code',
      tags: ['agent', 'cli'],
      processNames: ['claude.exe'],
      envHint: 'CLAUDE_CODE_ENTRYPOINT',
      detected: true,
      detectReason: 'found claude.exe',
      stateSources: ['hook', 'osc'],
      hasResume: true,
      hasTranscript: true,
    })
    expect(claude?.capabilities.canPrompt).toBe(true)
    expect(claude?.capabilities.canStreamTranscript).toBe(true)
    expect(entries[1]).toMatchObject({
      id: 'codex',
      displayName: 'Codex',
      detected: false,
      hasResume: false,
      hasTranscript: false,
    })
  })

  it('drops descriptors without an id and deduplicates ids', () => {
    const entries = normalizeDescriptorEntries([
      { id: 'one', display_name: 'One' },
      { id: 'one', display_name: 'Duplicate' },
      { display_name: 'Missing id' },
    ])
    expect(entries.map((entry) => entry.displayName)).toEqual(['One'])
  })

  it('reads the host flat capability and detect fields', () => {
    const entries = normalizeDescriptorEntries([
      {
        id: 'claude-code',
        displayName: 'Claude Code',
        tags: ['cli'],
        source: 'builtin',
        argv: ['claude'],
        cwd: 'workspace',
        stateSources: ['hook', 'screen'],
        detectProcessNames: ['claude.exe'],
        envHint: null,
        canPrompt: true,
        canApprove: false,
        canResume: true,
        canStreamTranscript: true,
        resumeKind: 'id',
        resumeTemplate: ['claude', '--resume', '{session_ref}'],
        detected: true,
        detectSource: 'process',
      },
    ])

    expect(entries[0]).toMatchObject({
      id: 'claude-code',
      processNames: ['claude.exe'],
      detected: true,
      detectReason: 'process',
      hasResume: true,
      hasTranscript: true,
      capabilities: {
        canPrompt: true,
        canApprove: false,
        canResume: true,
        canStreamTranscript: true,
      },
    })
  })
})

describe('runtime state arbitration view', () => {
  it('unwraps decision + explain and keeps the winning source/rule', () => {
    const state = normalizeRuntimeState({
      decision: {
        status: 'Blocked',
        source: 'screen',
        rule_id: 'visible-approval',
        evidence: 'approval box detected',
        fallback: false,
      },
      explain: 'screen rule visible-approval matched line 12',
    })

    expect(state.status).toBe('blocked')
    expect(state.source).toBe('screen')
    expect(state.ruleId).toBe('visible-approval')
    expect(state.evidence).toBe('approval box detected')
    expect(state.fallback).toBe(false)
    expect(state.explain).toBe('screen rule visible-approval matched line 12')
  })

  it('keeps unknown for unknown values and explains fallback decisions', () => {
    expect(normalizeRuntimeState(undefined).status).toBe('unknown')

    const fallback = normalizeRuntimeState({ status: 'idle', fallback: true })
    expect(fallback.status).toBe('idle')
    expect(fallback.explain).toContain('fallback=true')
  })
})

describe('runtime transcript pagination', () => {
  it('normalizes line records with a next cursor', () => {
    const page = normalizeRuntimeOutput(
      {
        lines: [
          { seq: 2, text: 'ready', stream: 'system' },
          { text: 'prompt', stream: 'stderr' },
        ],
        next_seq: 4,
      },
      1,
    )

    expect(page.nextSeq).toBe(4)
    expect(page.lines[0]).toMatchObject({ seq: 2, text: 'ready', stream: 'system' })
    expect(page.lines[1]).toMatchObject({ seq: 3, text: 'prompt', stream: 'stderr' })
  })

  it('splits text responses and deduplicates merged lines', () => {
    const page = normalizeRuntimeOutput('one\ntwo\n', 0)
    expect(page.lines.map((line) => line.text)).toEqual(['one', 'two'])
    expect(page.nextSeq).toBe(2)

    const base: RuntimeTranscriptLine[] = [
      { seq: 1, text: 'one', stream: 'stdout', at: null },
    ]
    const merged = mergeTranscriptLines(base, [
      { seq: 1, text: 'one again', stream: 'stdout', at: null },
      { seq: 2, text: 'two', stream: 'stdout', at: null },
    ])
    expect(merged.map((line) => line.text)).toEqual(['one', 'two'])
  })

  it('reconstructs host seqs from joined text, first_seq and truncation', () => {
    const page = normalizeRuntimeOutput(
      {
        runtimeId: 'rt-1',
        text: 'zero\none\ntwo',
        sinceSeq: 0,
        nextSeq: 3,
        firstSeq: 0,
        truncated: false,
      },
      0,
    )
    expect(page.lines.map((line) => line.seq)).toEqual([0, 1, 2])
    expect(page.nextSeq).toBe(3)

    const truncated = normalizeRuntimeOutput(
      {
        text: 'five\nsix',
        since_seq: 0,
        next_seq: 7,
        first_seq: 5,
        truncated: true,
      },
      0,
    )
    expect(truncated.lines.map((line) => line.seq)).toEqual([5, 6])
    expect(truncated.nextSeq).toBe(7)
    expect(truncated.truncated).toBe(true)
  })
})

describe('runtime launch/session/send normalization', () => {
  it('reads nested launch results and falls back to pane id', () => {
    expect(
      normalizeLaunchResult({
        runtime: { runtime_id: 'rt-1', pane_id: 'pane-1' },
        pid: 77,
      }),
    ).toEqual({ runtimeId: 'rt-1', paneId: 'pane-1', pid: 77 })

    expect(normalizeLaunchResult({ pane_id: 'pane-only' })).toEqual({
      runtimeId: 'pane-only',
      paneId: 'pane-only',
      pid: null,
    })
  })

  it('keeps an unavailable resume pane with its reason', () => {
    const sessions = normalizeRuntimeSessions({
      sessions: [
        {
          meta: {
            runtime_id: 'rt-old',
            pane_id: 'pane-old',
            descriptor_id: 'claude-code',
            pinned: true,
            started_at: '2026-12-07T08:00:00Z',
          },
          running: false,
          resume_unavailable: true,
          resume_reason: 'native session ref is invalid',
          status: 'unknown',
        },
      ],
    })

    expect(sessions).toHaveLength(1)
    expect(sessions[0]).toMatchObject({
      runtimeId: 'rt-old',
      paneId: 'pane-old',
      descriptorId: 'claude-code',
      pinned: true,
      running: false,
      resumeUnavailable: true,
      resumeReason: 'native session ref is invalid',
    })
  })

  it('recognizes an available resume and camelCase status fields', () => {
    const sessions = normalizeRuntimeSessions([
      {
        paneId: 'pane-2',
        runtimeId: 'rt-2',
        descriptorId: 'codex',
        running: false,
        resumeAvailable: true,
        decision: { status: 'idle', source: 'hook', ruleId: 'ready' },
      },
    ])

    expect(sessions[0]).toMatchObject({
      paneId: 'pane-2',
      status: 'idle',
      source: 'hook',
      ruleId: 'ready',
      resumeAvailable: true,
      resumeUnavailable: false,
    })
  })

  it('maps every send outcome and fails closed on an empty reply', () => {
    expect(normalizeRuntimeSendResult({ approved: true })).toEqual({
      outcome: 'approved',
      reason: null,
    })
    expect(
      normalizeRuntimeSendResult({ decision: 'rejected', reason: 'denied by rule' }),
    ).toEqual({ outcome: 'rejected', reason: 'denied by rule' })
    expect(normalizeRuntimeSendResult('sent')).toEqual({
      outcome: 'approved',
      reason: null,
    })
    expect(normalizeRuntimeSendResult({ status: 'ok', sent: false })).toEqual({
      outcome: 'rejected',
      reason: null,
    })
    expect(normalizeRuntimeSendResult(null).outcome).toBe('error')
  })

  it('maps the host status/outcome send view including cancel/unavailable', () => {
    expect(
      normalizeRuntimeSendResult({
        runtimeId: 'rt-1',
        status: 'sent',
        outcome: 'allowed',
      }),
    ).toEqual({ outcome: 'approved', reason: null })

    const cancelled = normalizeRuntimeSendResult({
      runtimeId: 'rt-1',
      status: 'rejected',
      outcome: 'cancelled',
    })
    expect(cancelled.outcome).toBe('rejected')
    expect(cancelled.reason).toContain('取消')

    const unavailable = normalizeRuntimeSendResult({
      runtimeId: 'rt-1',
      status: 'rejected',
      outcome: 'unavailable',
    })
    expect(unavailable.outcome).toBe('error')
    expect(unavailable.reason).toContain('不可用')
  })

  it('normalizes a resume reply and flags unavailable references', () => {
    expect(
      normalizeResumeResult({
        runtimeId: 'rt-1',
        paneId: 'pane-1',
        status: 'resumed',
        sessionRef: 'sess-1',
        pid: 42,
        reason: null,
      }),
    ).toEqual({
      runtimeId: 'rt-1',
      paneId: 'pane-1',
      status: 'resumed',
      reason: null,
      pid: 42,
    })

    expect(
      normalizeResumeResult({
        runtimeId: 'rt-1',
        paneId: 'pane-1',
        status: 'unavailable',
        reason: 'session-ref-missing',
      }),
    ).toMatchObject({
      status: 'unavailable',
      reason: 'session-ref-missing',
    })
  })
})
