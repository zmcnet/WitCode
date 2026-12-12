/**
 * Tool classification and "已执行 N 命令 / 已修改 M 文件" summary math for a
 * turn. Pure display logic: statuses are derived from the projection pair only.
 */
import { toolStatus } from './pairing'
import type { ConversationTurn, TurnToolItem } from './turns'

export type ToolCategory = 'run' | 'change' | 'explore' | 'other'

const RUN_TOOLS: ReadonlySet<string> = new Set([
  'shell',
  'shell_exec',
  'shell_kill',
  'shell_recall',
  'sandbox_exec',
  'exec',
  'bash',
  'run_command',
  'terminal',
  'powershell',
  'write_stdin',
])

const CHANGE_TOOLS: ReadonlySet<string> = new Set([
  'write',
  'write_file',
  'edit',
  'edit_file',
  'patch',
  'patch_file',
  'apply_patch',
])

const EXPLORE_TOOLS: ReadonlySet<string> = new Set([
  'read',
  'read_file',
  'view_file',
  'cat',
  'open_file',
  'glob',
  'grep',
  'list',
  'ls',
])

export function classifyTool(name: string): ToolCategory {
  const key = name.toLowerCase()
  if (RUN_TOOLS.has(key)) return 'run'
  if (CHANGE_TOOLS.has(key)) return 'change'
  if (EXPLORE_TOOLS.has(key)) return 'explore'
  return 'other'
}

export function isRunTool(name: string): boolean {
  return classifyTool(name) === 'run'
}

export function isChangeTool(name: string): boolean {
  return classifyTool(name) === 'change'
}

function record(value: unknown): Record<string, unknown> | null {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null
}

/** Best-effort changed path from write/edit/patch args. */
export function toolPath(args: unknown): string | null {
  const value = record(args)
  if (value === null) return null
  for (const key of ['path', 'file_path', 'file', 'filename', 'target']) {
    const entry = value[key]
    if (typeof entry === 'string' && entry.trim().length > 0) {
      return entry.trim().replace(/\\/g, '/')
    }
  }
  return null
}

export interface ToolSummary {
  total: number
  runs: number
  explores: number
  files: string[]
  unresolvedChanges: number
  hasActive: boolean
  active: TurnToolItem | null
}

export function summarizeTools(
  tools: readonly TurnToolItem[],
  running: boolean,
): ToolSummary {
  const files = new Set<string>()
  let runs = 0
  let explores = 0
  let unresolvedChanges = 0
  let active: TurnToolItem | null = null

  for (const tool of tools) {
    const category = classifyTool(tool.name)
    if (category === 'run') runs += 1
    if (category === 'explore') explores += 1
    if (category === 'change') {
      const path = toolPath(tool.args)
      if (path === null) unresolvedChanges += 1
      else files.add(path)
    }
    if (toolStatus(tool.result, running) === 'running') active = tool
  }

  return {
    total: tools.length,
    runs,
    explores,
    files: Array.from(files),
    unresolvedChanges,
    hasActive: active !== null,
    active,
  }
}

/** Summary sentence shown on the collapsed tool group. */
export function formatToolSummary(summary: ToolSummary, completed: boolean): string {
  const prefix = completed ? '已' : ''
  const parts: string[] = []
  if (summary.explores > 0) parts.push(`${prefix}查阅 ${summary.explores} 项`)
  if (summary.runs > 0) parts.push(`${prefix}执行 ${summary.runs} 命令`)
  if (summary.files.length > 0) parts.push(`${prefix}修改 ${summary.files.length} 文件`)
  if (summary.unresolvedChanges > 0) {
    parts.push(`${prefix}修改 ${summary.unresolvedChanges} 次（路径未知）`)
  }
  if (parts.length === 0) {
    return completed
      ? `已完成 ${summary.total} 个工具调用`
      : `正在执行 ${summary.total} 个工具调用`
  }
  return parts.join('，')
}

/** One-line detail for the currently running tool (or the last tool). */
export function activeToolDetail(tool: TurnToolItem | null): string | null {
  if (tool === null) return null
  const args = record(tool.args)
  if (args === null) return tool.name
  for (const key of ['command', 'cmd', 'path', 'file_path', 'file', 'pattern', 'query']) {
    const value = args[key]
    if (typeof value === 'string' && value.trim().length > 0) {
      const text = value.trim().replace(/\s+/g, ' ')
      return text.length > 90 ? `${text.slice(0, 90)}…` : text
    }
  }
  return tool.name
}

export interface TurnToolStats {
  summary: ToolSummary
  tools: TurnToolItem[]
  completed: boolean
}

/** Aggregates all tool rows of one turn (ordered by appearance). */
export function turnToolStats(turn: ConversationTurn): TurnToolStats {
  const tools = turn.items.filter((item): item is TurnToolItem => item.kind === 'tool')
  return {
    summary: summarizeTools(tools, turn.running),
    tools,
    completed: !turn.running,
  }
}
