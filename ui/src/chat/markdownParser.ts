/**
 * Block/inline parser for untrusted assistant text. Pure functions only so the
 * React component module can stay fast-refresh friendly.
 */

export type InlineNode =
  | { type: 'text'; text: string }
  | { type: 'code'; text: string }
  | { type: 'strong'; children: InlineNode[] }
  | { type: 'em'; children: InlineNode[] }

export type MarkdownBlock =
  | { type: 'paragraph'; text: string }
  | { type: 'heading'; level: number; text: string }
  | { type: 'list'; ordered: boolean; items: string[] }
  | { type: 'code'; language: string; text: string }
  | { type: 'blockquote'; text: string }

const ORDERED_ITEM = /^\s{0,3}(\d{1,9})[.)]\s+(.*)$/
const BULLET_ITEM = /^\s{0,3}[-*+]\s+(.*)$/
const HEADING = /^\s{0,3}(#{1,6})\s+(.*)$/
const FENCE = /^\s{0,3}(`{3,}|~{3,})\s*([^\s`]*)\s*$/
const BLOCKQUOTE = /^\s{0,3}>\s?(.*)$/

function isFenceClose(line: string, marker: string): boolean {
  const trimmed = line.trim()
  if (trimmed.length < marker.length) return false
  if (!trimmed.startsWith(marker[0] ?? '')) return false
  return /^(`{3,}|~{3,})\s*$/.test(trimmed)
}

/** Splits assistant text into display blocks. CRLF is tolerated. */
export function parseMarkdownBlocks(source: string): MarkdownBlock[] {
  if (source.length === 0) return []

  const lines = source.replace(/\r\n/g, '\n').split('\n')
  const blocks: MarkdownBlock[] = []
  let index = 0
  let paragraph: string[] = []

  const flushParagraph = () => {
    if (paragraph.length === 0) return
    blocks.push({ type: 'paragraph', text: paragraph.join('\n') })
    paragraph = []
  }

  while (index < lines.length) {
    const line = lines[index] ?? ''

    const fence = FENCE.exec(line)
    if (fence) {
      flushParagraph()
      const marker = fence[1] ?? '```'
      const language = fence[2] ?? ''
      const body: string[] = []
      index += 1
      while (index < lines.length && !isFenceClose(lines[index] ?? '', marker)) {
        body.push(lines[index] ?? '')
        index += 1
      }
      // Consume the closing fence when present.
      if (index < lines.length) index += 1
      blocks.push({ type: 'code', language, text: body.join('\n') })
      continue
    }

    if (line.trim().length === 0) {
      flushParagraph()
      index += 1
      continue
    }

    const heading = HEADING.exec(line)
    if (heading) {
      flushParagraph()
      blocks.push({
        type: 'heading',
        level: (heading[1] ?? '#').length,
        text: heading[2] ?? '',
      })
      index += 1
      continue
    }

    const quote = BLOCKQUOTE.exec(line)
    if (quote) {
      flushParagraph()
      const quoted: string[] = [quote[1] ?? '']
      index += 1
      while (index < lines.length) {
        const next = BLOCKQUOTE.exec(lines[index] ?? '')
        if (!next) break
        quoted.push(next[1] ?? '')
        index += 1
      }
      blocks.push({ type: 'blockquote', text: quoted.join('\n') })
      continue
    }

    const ordered = ORDERED_ITEM.exec(line)
    const bullet = BULLET_ITEM.exec(line)
    if (ordered || bullet) {
      flushParagraph()
      const isOrdered = ordered !== null
      const items: string[] = [ordered?.[2] ?? bullet?.[1] ?? '']
      index += 1
      // Continuation lines (indented) belong to the previous item.
      while (index < lines.length) {
        const next = lines[index] ?? ''
        if (next.trim().length === 0) break
        const nextOrdered = ORDERED_ITEM.exec(next)
        const nextBullet = BULLET_ITEM.exec(next)
        if (nextOrdered || nextBullet) {
          if ((nextOrdered !== null) !== isOrdered) break
          items.push(nextOrdered?.[2] ?? nextBullet?.[1] ?? '')
          index += 1
          continue
        }
        if (/^\s{2,}\S/.test(next)) {
          const last = items.length - 1
          items[last] = `${items[last] ?? ''}\n${next.trim()}`
          index += 1
          continue
        }
        break
      }
      blocks.push({ type: 'list', ordered: isOrdered, items })
      continue
    }

    paragraph.push(line)
    index += 1
  }

  flushParagraph()
  return blocks
}

function isEscaped(text: string, index: number): boolean {
  let backslashes = 0
  for (let cursor = index - 1; cursor >= 0 && text[cursor] === '\\'; cursor -= 1) {
    backslashes += 1
  }
  return backslashes % 2 === 1
}

/** Parses inline markdown into text/code/strong/em nodes. */
export function parseInline(source: string): InlineNode[] {
  const nodes: InlineNode[] = []
  let buffer = ''
  let index = 0

  const flush = () => {
    if (buffer.length > 0) {
      nodes.push({ type: 'text', text: buffer })
      buffer = ''
    }
  }

  while (index < source.length) {
    const char = source[index] ?? ''

    if (char === '\\' && index + 1 < source.length) {
      buffer += source[index + 1] ?? ''
      index += 2
      continue
    }

    if (char === '`' && !isEscaped(source, index)) {
      const end = source.indexOf('`', index + 1)
      if (end > index + 1) {
        flush()
        nodes.push({ type: 'code', text: source.slice(index + 1, end) })
        index = end + 1
        continue
      }
    }

    if (char === '*' && source.startsWith('**', index) && !isEscaped(source, index)) {
      const end = source.indexOf('**', index + 2)
      if (end > index + 2) {
        flush()
        nodes.push({
          type: 'strong',
          children: parseInline(source.slice(index + 2, end)),
        })
        index = end + 2
        continue
      }
    }

    if (char === '*' && !isEscaped(source, index) && source[index + 1] !== '*') {
      const end = source.indexOf('*', index + 1)
      if (end > index + 1 && source[end - 1] !== '*' && !isEscaped(source, end)) {
        flush()
        nodes.push({
          type: 'em',
          children: parseInline(source.slice(index + 1, end)),
        })
        index = end + 1
        continue
      }
    }

    buffer += char
    index += 1
  }

  flush()
  return nodes
}
