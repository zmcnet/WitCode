import { describe, expect, it } from 'vitest'
import type { ProjectedMessage } from '../lib/projection'
import {
  classifyTool,
  formatToolSummary,
  summarizeTools,
  toolPath,
} from './toolSummary'
import type { TurnToolItem } from './turns'

function tool(
  name: string,
  args: unknown,
  result: ProjectedMessage | null = null,
): TurnToolItem {
  return {
    kind: 'tool',
    key: `${name}:${Math.random()}`,
    callId: 'c1',
    name,
    args,
    result,
  }
}

describe('toolSummary', () => {
  it('classifies built-in tools', () => {
    expect(classifyTool('shell_exec')).toBe('run')
    expect(classifyTool('sandbox_exec')).toBe('run')
    expect(classifyTool('write_file')).toBe('change')
    expect(classifyTool('edit')).toBe('change')
    expect(classifyTool('read_file')).toBe('explore')
    expect(classifyTool('grep')).toBe('explore')
    expect(classifyTool('mcp_thing')).toBe('other')
  })

  it('extracts and de-duplicates changed paths', () => {
    expect(toolPath({ path: 'src\\a.ts' })).toBe('src/a.ts')
    expect(toolPath({ file_path: 'b.ts' })).toBe('b.ts')
    expect(toolPath({ nope: 1 })).toBeNull()

    const summary = summarizeTools(
      [
        tool('write_file', { path: 'src/a.ts' }),
        tool('edit', { path: 'src/a.ts' }),
        tool('patch', { path: 'src/b.ts' }),
        tool('write_file', {}),
      ],
      false,
    )
    expect(summary.files).toEqual(['src/a.ts', 'src/b.ts'])
    expect(summary.unresolvedChanges).toBe(1)
  })

  it('formats the supported counts without inventing zero categories', () => {
    const summary = summarizeTools(
      [
        tool('read_file', { path: 'a.ts' }),
        tool('shell_exec', { command: 'npm test' }),
        tool('write_file', { path: 'src/a.ts' }),
      ],
      false,
    )
    expect(formatToolSummary(summary, true)).toBe(
      '已查阅 1 项，已执行 1 命令，已修改 1 文件',
    )
    expect(formatToolSummary(summary, false)).toBe(
      '查阅 1 项，执行 1 命令，修改 1 文件',
    )
  })

  it('detects the active tool from an unpaired call during a run', () => {
    const summary = summarizeTools([tool('shell_exec', { command: 'npm test' })], true)
    expect(summary.hasActive).toBe(true)
    expect(summary.active?.name).toBe('shell_exec')
  })
})
