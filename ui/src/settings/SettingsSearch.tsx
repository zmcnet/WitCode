import { useEffect, useRef, useState, type KeyboardEvent } from 'react'

export interface SettingsSearchItem<T extends string> {
  id: T
  label: string
  hint: string
  groupLabel: string
  keywords: readonly string[]
}

interface SettingsSearchProps<T extends string> {
  items: readonly SettingsSearchItem<T>[]
  onSelect: (id: T) => void
}

function SearchIcon() {
  return (
    <svg
      width="15"
      height="15"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.8"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
      focusable="false"
    >
      <circle cx="11" cy="11" r="6.5" />
      <path d="M16 16l4 4" />
    </svg>
  )
}

function ClearIcon() {
  return (
    <svg
      width="12"
      height="12"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="2"
      strokeLinecap="round"
      aria-hidden="true"
      focusable="false"
    >
      <path d="M6 6l12 12M18 6L6 18" />
    </svg>
  )
}

function normalize(value: string): string {
  return value.normalize('NFKC').toLowerCase().trim()
}

/**
 * Local settings search. Desktop renders the field inline in the nav rail;
 * the <1024px icon rail renders a trigger that expands the same field as a
 * floating popover. Filtering only touches labels/hints/keywords, never the
 * settings payload.
 */
export function SettingsSearch<T extends string>({
  items,
  onSelect,
}: SettingsSearchProps<T>) {
  const [query, setQuery] = useState('')
  const [active, setActive] = useState(0)
  const [open, setOpen] = useState(false)
  const inputRef = useRef<HTMLInputElement>(null)
  const rootRef = useRef<HTMLDivElement>(null)

  useEffect(() => {
    if (!open) return
    const onPointerDown = (event: PointerEvent) => {
      if (!rootRef.current?.contains(event.target as Node)) setOpen(false)
    }
    document.addEventListener('pointerdown', onPointerDown, true)
    return () => document.removeEventListener('pointerdown', onPointerDown, true)
  }, [open])

  const needle = normalize(query)
  const results = needle.length === 0
    ? []
    : items.filter((item) =>
        [item.label, item.hint, item.groupLabel, ...item.keywords].some(
          (value) => normalize(value).includes(needle),
        ),
      )

  const select = (id: T) => {
    onSelect(id)
    setQuery('')
    setActive(0)
    setOpen(false)
  }

  const handleKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    if (event.key === 'Escape') {
      // The overlay closes on document Escape; keep search dismissal local.
      event.stopPropagation()
      event.preventDefault()
      if (query.length > 0) {
        setQuery('')
        setActive(0)
      } else {
        setOpen(false)
        inputRef.current?.blur()
      }
      return
    }
    if (results.length === 0) return
    if (event.key === 'ArrowDown') {
      event.preventDefault()
      setActive((current) => (current + 1) % results.length)
      return
    }
    if (event.key === 'ArrowUp') {
      event.preventDefault()
      setActive((current) => (current - 1 + results.length) % results.length)
      return
    }
    if (event.key === 'Enter') {
      event.preventDefault()
      const target = results[active] ?? results[0]
      if (target) select(target.id)
    }
  }

  const openSearch = () => {
    setOpen(true)
    // Focus after the popover becomes visible.
    window.setTimeout(() => inputRef.current?.focus(), 0)
  }

  return (
    <div
      ref={rootRef}
      className={`settings-search ${open ? 'is-open' : ''}`}
      data-state={open ? 'open' : 'closed'}
    >
      <button
        type="button"
        className="settings-search-trigger"
        aria-label="搜索设置"
        aria-expanded={open}
        onClick={() => {
          if (open) setOpen(false)
          else openSearch()
        }}
      >
        <SearchIcon />
      </button>

      <div className="settings-search-field">
        <span className="settings-search-icon" aria-hidden="true">
          <SearchIcon />
        </span>
        <input
          ref={inputRef}
          type="text"
          role="searchbox"
          aria-label="搜索设置"
          className="settings-search-input"
          placeholder="搜索设置"
          value={query}
          onChange={(event) => {
            setQuery(event.target.value)
            setActive(0)
          }}
          onKeyDown={handleKeyDown}
        />
        {query.length > 0 && (
          <button
            type="button"
            className="settings-search-clear"
            aria-label="清空搜索"
            onClick={() => {
              setQuery('')
              setActive(0)
              inputRef.current?.focus()
            }}
          >
            <ClearIcon />
          </button>
        )}
      </div>

      {needle.length > 0 && (
        <ul
          className="settings-search-results"
          role="listbox"
          aria-label="搜索结果"
        >
          {results.length === 0 ? (
            <li className="settings-search-empty" role="status">
              没有匹配的设置项
            </li>
          ) : (
            results.map((item, index) => (
              <li
                key={item.id}
                role="option"
                aria-selected={index === active}
                className={`settings-search-result ${
                  index === active ? 'is-active' : ''
                }`}
                onMouseDown={(event) => {
                  event.preventDefault()
                  select(item.id)
                }}
              >
                <span className="settings-search-result-label">{item.label}</span>
                <span className="settings-search-result-hint">
                  {item.groupLabel} · {item.hint}
                </span>
              </li>
            ))
          )}
        </ul>
      )}
    </div>
  )
}
