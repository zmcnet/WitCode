import { describe, expect, it } from 'vitest'
import { classifyDiffLine, parseUnifiedDiff } from './diff'

describe('classifyDiffLine', () => {
  it('separates added, removed, context, hunk and metadata lines', () => {
    expect(classifyDiffLine('+const added = true')).toBe('add')
    expect(classifyDiffLine('-const removed = true')).toBe('remove')
    expect(classifyDiffLine(' const context = true')).toBe('context')
    expect(classifyDiffLine('')).toBe('context')
    expect(classifyDiffLine('@@ -1,2 +1,2 @@')).toBe('hunk')
    expect(classifyDiffLine('diff --git a/a.ts b/a.ts')).toBe('meta')
    expect(classifyDiffLine('index 123..456 100644')).toBe('meta')
    expect(classifyDiffLine('\\ No newline at end of file')).toBe('meta')
  })

  it('treats file headers as metadata even though they start with +/-', () => {
    expect(classifyDiffLine('--- a/src/a.ts')).toBe('meta')
    expect(classifyDiffLine('+++ b/src/a.ts')).toBe('meta')
  })
})

describe('parseUnifiedDiff', () => {
  it('returns no lines for an empty diff', () => {
    expect(parseUnifiedDiff('')).toEqual([])
  })

  it('keeps line order and drops the trailing newline artefact', () => {
    const diff = [
      '--- a/file.txt',
      '+++ b/file.txt',
      '@@ -1,2 +1,2 @@',
      ' same',
      '-old',
      '+new',
      '',
    ].join('\n')

    expect(parseUnifiedDiff(diff)).toEqual([
      { kind: 'meta', text: '--- a/file.txt' },
      { kind: 'meta', text: '+++ b/file.txt' },
      { kind: 'hunk', text: '@@ -1,2 +1,2 @@' },
      { kind: 'context', text: ' same' },
      { kind: 'remove', text: '-old' },
      { kind: 'add', text: '+new' },
    ])
  })

  it('accepts CRLF input without leaving carriage returns', () => {
    const lines = parseUnifiedDiff('-old\r\n+new\r\n')

    expect(lines).toEqual([
      { kind: 'remove', text: '-old' },
      { kind: 'add', text: '+new' },
    ])
  })

  it('preserves empty context lines inside the diff', () => {
    const lines = parseUnifiedDiff([' a', '', ' b', ''].join('\n'))

    expect(lines.map((line) => line.kind)).toEqual([
      'context',
      'context',
      'context',
    ])
  })
})
