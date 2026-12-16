import { useEffect, useRef, useState, type KeyboardEvent } from 'react'
import { Search, X } from 'lucide-react'
import { cn } from '@/components/lib/utils'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'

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
      className={cn(
        'settings-search relative px-3 pb-3 max-lg:flex max-lg:justify-center max-lg:px-2',
        open &&
          'is-open max-lg:fixed max-lg:left-[60px] max-lg:top-[72px] max-lg:z-[70] max-lg:w-[280px] max-lg:px-0 max-[760px]:left-[54px] max-[760px]:w-[calc(100vw-68px)]',
      )}
      data-state={open ? 'open' : 'closed'}
    >
      <Button
        type="button"
        variant="outline"
        size="icon-lg"
        className={cn(
          'settings-search-trigger hidden rounded-xl border-border bg-surface text-foreground-subtle hover:bg-hover hover:text-foreground max-lg:flex',
          open && 'max-lg:hidden',
        )}
        aria-label="搜索设置"
        aria-expanded={open}
        onClick={() => {
          if (open) setOpen(false)
          else openSearch()
        }}
      >
        <Search className="size-4" aria-hidden="true" />
      </Button>

      <div
        className={cn(
          'relative w-full max-lg:hidden',
          open && 'max-lg:block',
        )}
      >
        <div className="settings-search-field relative">
          <Search
            className="pointer-events-none absolute left-3 top-1/2 size-4 -translate-y-1/2 text-foreground-subtle"
            aria-hidden="true"
          />
          <Input
            ref={inputRef}
            type="text"
            role="searchbox"
            aria-label="搜索设置"
            size="lg"
            className="settings-search-input h-9 rounded-xl border-input-border bg-input pl-9 pr-9 text-ui-base"
            placeholder="搜索设置"
            value={query}
            onChange={(event) => {
              setQuery(event.target.value)
              setActive(0)
            }}
            onKeyDown={handleKeyDown}
          />
          {query.length > 0 && (
            <Button
              type="button"
              variant="ghost"
              size="icon-sm"
              className="settings-search-clear absolute right-1 top-1/2 -translate-y-1/2 rounded-full text-foreground-subtle"
              aria-label="清空搜索"
              onClick={() => {
                setQuery('')
                setActive(0)
                inputRef.current?.focus()
              }}
            >
              <X className="size-3.5" aria-hidden="true" />
            </Button>
          )}
        </div>

        {needle.length > 0 && (
          <ul
            className="settings-search-results absolute left-0 right-0 top-[calc(100%+4px)] z-30 overflow-y-auto rounded-lg border border-popover-border bg-menu p-1"
            role="listbox"
            aria-label="搜索结果"
          >
            {results.length === 0 ? (
              <li
                className="settings-search-empty px-2 py-3 text-center text-ui-sm text-foreground-subtle"
                role="status"
              >
                没有匹配的设置项
              </li>
            ) : (
              results.map((item, index) => (
                <li
                  key={item.id}
                  role="option"
                  aria-selected={index === active}
                  className={cn(
                    'settings-search-result flex cursor-pointer flex-col gap-0.5 rounded-md px-2 py-1.5',
                    index === active
                      ? 'is-active bg-menu-hover text-foreground'
                      : 'text-foreground-subtle hover:bg-menu-hover hover:text-foreground',
                  )}
                  onMouseDown={(event) => {
                    event.preventDefault()
                    select(item.id)
                  }}
                >
                  <span className="settings-search-result-label text-ui-base font-medium">
                    {item.label}
                  </span>
                  <span className="settings-search-result-hint text-ui-xs text-foreground-subtlest">
                    {item.groupLabel} · {item.hint}
                  </span>
                </li>
              ))
            )}
          </ul>
        )}
      </div>
    </div>
  )
}
