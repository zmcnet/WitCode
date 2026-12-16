/**
 * Safe assistant-text renderer. Parsing lives in markdownParser.ts; this file
 * only maps parsed nodes to React elements. Never uses HTML injection.
 *
 * While a run is streaming, freshly appended units mount with a CSS opacity
 * transition (`data-chat-reveal`). Already visible units stay as spans in the
 * same sibling order so React keeps their DOM nodes and does not replay.
 */
import { Fragment, type CSSProperties, type ReactNode } from 'react'
import {
  parseInline,
  parseMarkdownBlocks,
  type InlineNode,
  type MarkdownBlock,
} from './markdownParser'
import { segmentRevealUnits, visibleTextLength } from './streaming'

export interface MarkdownTextProps {
  text: string
  /** Stream mode: the newest visible characters fade in, older text is settled. */
  reveal?: boolean | undefined
}

interface RevealClock {
  index: number
}

interface RevealState {
  /** Settled visible characters at the start of this block. */
  threshold: number
  cursor: number
  clock: RevealClock
}

const REVEAL_STAGGER_MS = 16
const REVEAL_MAX_DELAY_MS = 240
/** Roughly 20–30 CJK characters / one short sentence worth of tail. */
const REVEAL_TAIL_CHARS = 28

const PARAGRAPH_CLASS =
  'chat-prose-paragraph mb-3 whitespace-pre-wrap break-words text-ui-base leading-relaxed text-foreground last:mb-0'
const QUOTE_CLASS =
  'chat-prose-quote mb-3 whitespace-pre-wrap border-l-2 border-border pl-3 text-ui-base leading-relaxed text-foreground-subtle last:mb-0'
const LIST_BASE_CLASS =
  'chat-prose-list mb-3 pl-5 text-ui-base leading-relaxed text-foreground marker:text-foreground-subtlest [&>li+li]:mt-1 last:mb-0'
const INLINE_CODE_CLASS =
  'chat-inline-code rounded-sm bg-markdown-inline-code px-1 py-0.5 font-mono text-ui-sm break-words text-foreground'
const CODE_BLOCK_CLASS =
  'chat-code-block mb-3 overflow-hidden rounded-lg border border-border bg-card last:mb-0'

const HEADING_LEVEL_CLASS: Record<number, string> = {
  1: 'text-ui-xl font-semibold',
  2: 'text-ui-lg font-semibold',
  3: 'text-ui-base font-semibold',
  4: 'text-ui-base font-semibold',
  5: 'text-ui-base font-medium',
  6: 'text-ui-base font-medium',
}

function headingClass(level: number): string {
  const clamped = Math.min(6, Math.max(1, level))
  return `chat-prose-heading mt-5 mb-2 leading-snug text-foreground first:mt-0 ${
    HEADING_LEVEL_CLASS[clamped] ?? 'text-ui-base font-semibold'
  }`
}

function revealStyle(clock: RevealClock): CSSProperties {
  const delay = Math.min(clock.index * REVEAL_STAGGER_MS, REVEAL_MAX_DELAY_MS)
  clock.index += 1
  return { '--chat-reveal-delay': `${delay}ms` } as CSSProperties
}

function inlineLength(nodes: readonly InlineNode[]): number {
  let total = 0
  for (const node of nodes) {
    if (node.type === 'text' || node.type === 'code') total += node.text.length
    else total += inlineLength(node.children)
  }
  return total
}

function blockLength(block: MarkdownBlock): number {
  switch (block.type) {
    case 'code':
      return block.text.length
    case 'list':
      return block.items.reduce(
        (total, item) => total + inlineLength(parseInline(item)),
        0,
      )
    case 'paragraph':
    case 'heading':
    case 'blockquote':
      return inlineLength(parseInline(block.text))
  }
}

function renderInlineNodesPlain(nodes: InlineNode[], keyPrefix: string): ReactNode[] {
  return nodes.map((node, index) => {
    const key = `${keyPrefix}:${index}`
    switch (node.type) {
      case 'text':
        return node.text
      case 'code':
        return (
          <code key={key} className={INLINE_CODE_CLASS}>
            {node.text}
          </code>
        )
      case 'strong':
        return (
          <strong key={key} className="font-semibold text-foreground">
            {renderInlineNodesPlain(node.children, key)}
          </strong>
        )
      case 'em':
        return <em key={key}>{renderInlineNodesPlain(node.children, key)}</em>
    }
  })
}

function renderInlineNodes(
  nodes: InlineNode[],
  keyPrefix: string,
  reveal: RevealState | undefined,
): ReactNode[] {
  if (reveal === undefined) return renderInlineNodesPlain(nodes, keyPrefix)

  return nodes.map((node, index) => {
    const key = `${keyPrefix}:${index}`
    switch (node.type) {
      case 'text': {
        const units = segmentRevealUnits(node.text)
        let unitCursor = reveal.cursor
        reveal.cursor += node.text.length
        return (
          <Fragment key={key}>
            {units.map((unit, unitIndex) => {
              const unitStart = unitCursor
              unitCursor += unit.length
              if (unit.trim().length === 0) return unit
              const fresh = unitStart >= reveal.threshold
              return (
                <span
                  key={`${key}:u${unitIndex}`}
                  className="chat-reveal-unit"
                  data-chat-reveal={fresh ? 'new' : 'settled'}
                  style={fresh ? revealStyle(reveal.clock) : undefined}
                >
                  {unit}
                </span>
              )
            })}
          </Fragment>
        )
      }
      case 'code': {
        const start = reveal.cursor
        reveal.cursor += node.text.length
        const fresh = start >= reveal.threshold
        return (
          <code
            key={key}
            className={`${INLINE_CODE_CLASS} chat-reveal-unit`}
            data-chat-reveal={fresh ? 'new' : 'settled'}
            style={fresh ? revealStyle(reveal.clock) : undefined}
          >
            {node.text}
          </code>
        )
      }
      case 'strong':
      case 'em': {
        const start = reveal.cursor
        reveal.cursor += inlineLength(node.children)
        const fresh = start >= reveal.threshold
        const Tag = node.type === 'strong' ? 'strong' : 'em'
        return (
          <Tag
            key={key}
            className={
              node.type === 'strong'
                ? 'chat-reveal-unit font-semibold text-foreground'
                : 'chat-reveal-unit'
            }
            data-chat-reveal={fresh ? 'new' : 'settled'}
            style={fresh ? revealStyle(reveal.clock) : undefined}
          >
            {renderInlineNodesPlain(node.children, key)}
          </Tag>
        )
      }
    }
  })
}

function Heading({
  level,
  text,
  reveal,
}: {
  level: number
  text: string
  reveal: RevealState | undefined
}) {
  // Keep model headings below the application's h1/h2 hierarchy.
  const Tag = level <= 2 ? 'h3' : level === 3 ? 'h4' : 'h5'
  return (
    <Tag className={headingClass(level)}>
      {renderInlineNodes(parseInline(text), 'heading', reveal)}
    </Tag>
  )
}

function renderBlock(
  block: MarkdownBlock,
  key: string,
  reveal: RevealState | undefined,
): ReactNode {
  switch (block.type) {
    case 'paragraph':
      return (
        <p key={key} className={PARAGRAPH_CLASS}>
          {renderInlineNodes(parseInline(block.text), key, reveal)}
        </p>
      )
    case 'heading':
      return <Heading key={key} level={block.level} text={block.text} reveal={reveal} />
    case 'blockquote':
      return (
        <blockquote key={key} className={QUOTE_CLASS}>
          {renderInlineNodes(parseInline(block.text), key, reveal)}
        </blockquote>
      )
    case 'list': {
      const ListTag = block.ordered ? 'ol' : 'ul'
      const listClass = `${LIST_BASE_CLASS} ${block.ordered ? 'list-decimal' : 'list-disc'}`
      return (
        <ListTag key={key} className={listClass}>
          {block.items.map((item, itemIndex) => (
            <li key={`${key}:${itemIndex}`}>
              {renderInlineNodes(parseInline(item), `${key}:${itemIndex}`, reveal)}
            </li>
          ))}
        </ListTag>
      )
    }
    case 'code': {
      const fresh =
        reveal !== undefined && reveal.threshold < block.text.length
      return (
        <div
          key={key}
          className={CODE_BLOCK_CLASS}
          {...(reveal === undefined
            ? {}
            : {
                'data-chat-reveal': fresh ? 'new' : 'settled',
                ...(fresh ? { style: revealStyle(reveal.clock) } : {}),
              })}
        >
          {block.language.length > 0 && (
            <span className="chat-code-lang flex items-center border-b border-border bg-surface px-3 py-1.5 font-mono text-ui-xs tracking-wide text-foreground-subtle">
              {block.language}
            </span>
          )}
          <pre
            className="m-0 overflow-auto bg-card p-3 font-mono text-ui-sm leading-relaxed text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-input-border-focused"
            tabIndex={0}
            aria-label={block.language ? `${block.language} 代码块` : '代码块'}
          >
            <code>{block.text}</code>
          </pre>
        </div>
      )
    }
  }
}

/** Renders untrusted assistant markdown as safe React elements. */
export function MarkdownText({ text, reveal = false }: MarkdownTextProps) {
  const blocks = parseMarkdownBlocks(text)
  const lengths = blocks.map(blockLength)
  // Offsets are precomputed without mutating a captured variable; the map
  // callback below then only reads them.
  const offsets = blocks.map((_, index) =>
    lengths.slice(0, index).reduce((total, length) => total + length, 0),
  )
  const settledVisible = reveal
    ? Math.max(0, visibleTextLength(text) - REVEAL_TAIL_CHARS)
    : Number.POSITIVE_INFINITY
  const clock: RevealClock = { index: 0 }

  return (
    <div className="chat-prose max-w-full text-ui-base leading-relaxed text-foreground">
      {blocks.map((block, index) => {
        const key = `block:${index}`
        const state: RevealState | undefined = reveal
          ? {
              threshold: Math.max(0, settledVisible - (offsets[index] ?? 0)),
              cursor: 0,
              clock,
            }
          : undefined
        return renderBlock(block, key, state)
      })}
    </div>
  )
}
