/**
 * Streaming reveal helpers.
 *
 * The host replaces message content on every projection delta. The renderer
 * treats the newest visible suffix as "fresh" and keeps older text settled;
 * only opacity is animated: text occupies its final position from the first
 * frame, keeping height stable for anchored scrolling.
 */
import {
  parseInline,
  parseMarkdownBlocks,
  type InlineNode,
} from './markdownParser'

const REVEAL_FALLBACK_WORD_RE = /\s+|[\p{L}\p{N}_]+|[^\s\p{L}\p{N}_]/gu
const REVEAL_CJK_RE = /[\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}]/u

let cachedWordSegmenter: Intl.Segmenter | null | undefined

function getWordSegmenter(): Intl.Segmenter | null {
  if (cachedWordSegmenter !== undefined) return cachedWordSegmenter
  cachedWordSegmenter =
    typeof Intl !== 'undefined' && typeof Intl.Segmenter === 'function'
      ? new Intl.Segmenter(undefined, { granularity: 'word' })
      : null
  return cachedWordSegmenter
}

/** Latin text splits on words; CJK splits per code point for a typewriter feel. */
export function segmentRevealUnits(text: string): string[] {
  const segmenter = getWordSegmenter()
  const words = segmenter
    ? Array.from(segmenter.segment(text), ({ segment }) => segment)
    : (text.match(REVEAL_FALLBACK_WORD_RE) ?? [text])
  const units: string[] = []
  for (const word of words) {
    if (REVEAL_CJK_RE.test(word)) units.push(...Array.from(word))
    else units.push(word)
  }
  return units
}

/** True when the new content is a pure, reasonably sized append. */
function inlineLength(nodes: readonly InlineNode[]): number {
  let total = 0
  for (const node of nodes) {
    if (node.type === 'text' || node.type === 'code') total += node.text.length
    else total += inlineLength(node.children)
  }
  return total
}

/**
 * Character count of the rendered (markdown-stripped) text. Renderers use this
 * to map the source prefix length onto visible units without exposing parser
 * internals to the projection layer.
 */
export function visibleTextLength(source: string): number {
  let total = 0
  for (const block of parseMarkdownBlocks(source)) {
    switch (block.type) {
      case 'code':
        total += block.text.length
        break
      case 'list':
        for (const item of block.items) total += inlineLength(parseInline(item))
        break
      case 'paragraph':
      case 'heading':
      case 'blockquote':
        total += inlineLength(parseInline(block.text))
        break
    }
  }
  return total
}
