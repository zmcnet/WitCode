/**
 * Minimal unified-diff classifier used by the approval card. It is display
 * only: no parsing of patch semantics, no local application of changes.
 */

export type DiffLineKind = 'add' | 'remove' | 'context' | 'hunk' | 'meta'

export interface DiffLine {
  kind: DiffLineKind
  text: string
}

const META_PREFIXES: readonly string[] = [
  'diff --git ',
  'index ',
  'new file mode ',
  'deleted file mode ',
  'old mode ',
  'new mode ',
  'similarity index ',
  'dissimilarity index ',
  'rename from ',
  'rename to ',
  'copy from ',
  'copy to ',
  'Binary files ',
  'GIT binary patch',
  'literal ',
  'delta ',
]

/** Classifies one raw diff line. File headers (`---`/`+++`) are metadata. */
export function classifyDiffLine(text: string): DiffLineKind {
  if (text.startsWith('--- ') || text.startsWith('+++ ')) return 'meta'
  if (text.startsWith('@@')) return 'hunk'
  if (text.startsWith('\\')) return 'meta'
  if (META_PREFIXES.some((prefix) => text.startsWith(prefix))) return 'meta'
  if (text.startsWith('+')) return 'add'
  if (text.startsWith('-')) return 'remove'
  return 'context'
}

/** Splits a unified diff into coloured lines (CRLF tolerant). */
export function parseUnifiedDiff(diff: string): DiffLine[] {
  if (diff.length === 0) return []

  const lines = diff.replace(/\r\n/g, '\n').split('\n')
  if (lines[lines.length - 1] === '') {
    lines.pop()
  }

  return lines.map((text) => ({ kind: classifyDiffLine(text), text }))
}
