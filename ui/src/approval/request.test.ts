import { describe, expect, it } from 'vitest'
import { normalizeApprovalRequest, normalizeScope } from './request'

describe('approval request normalization', () => {
  it('maps a command request to an ApprovalCardModel', () => {
    const item = normalizeApprovalRequest({
      session_id: 's1',
      correlation_id: 'corr-1',
      item_id: 'corr-1',
      reason: '执行命令需要审批',
      args_hash: 'hash-1',
      kind: 'command',
      title: '执行命令：shell_exec',
      risk_level: 'high',
      actions: ['approve', 'deny', 'abort', 'approve_for_session'],
      command: { argv: ['npm', 'run', 'test'], cwd: 'C:/work/demo' },
    })

    expect(item).not.toBeNull()
    expect(item?.sessionId).toBe('s1')
    expect(item?.model.kind).toBe('command')
    expect(item?.model.riskLevel).toBe('high')
    expect(item?.model.command).toEqual({
      argv: ['npm', 'run', 'test'],
      cwd: 'C:/work/demo',
    })
    expect(item?.model.actions).toContain('approve_for_session')
  })

  it('maps an edit request including the unified diff', () => {
    const item = normalizeApprovalRequest({
      correlation_id: 'corr-2',
      kind: 'edit',
      reason: '写入文件需要审批',
      args_hash: 'hash-2',
      edit: { path: 'src/a.ts', diff: '--- a/src/a.ts\n+++ b/src/a.ts\n' },
      actions: ['approve', 'deny'],
    })

    expect(item?.model.edit).toEqual({
      path: 'src/a.ts',
      diff: '--- a/src/a.ts\n+++ b/src/a.ts\n',
    })
    expect(item?.model.actions).toEqual(['approve', 'deny'])
  })

  it('rejects payloads without correlation id or matching subject', () => {
    expect(normalizeApprovalRequest(null)).toBeNull()
    expect(normalizeApprovalRequest({ correlation_id: '' })).toBeNull()
    expect(
      normalizeApprovalRequest({ correlation_id: 'c', kind: 'edit' }),
    ).toBeNull()
    expect(
      normalizeApprovalRequest({
        correlation_id: 'c',
        kind: 'command',
        edit: { path: 'x', diff: '' },
      }),
    ).toBeNull()
  })

  it('accepts only the closed scope set', () => {
    expect(normalizeScope('session')).toBe('session')
    expect(normalizeScope('workspace')).toBe('workspace')
    expect(normalizeScope('everything')).toBeUndefined()
    expect(normalizeScope(undefined)).toBeUndefined()
  })
})
