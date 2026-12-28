import {
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { createPortal } from "react-dom";
import { Icon } from "./Icon";

export interface AgentDropdownOption {
  value: string;
  label: string;
  hint?: string;
}

interface AgentDropdownProps {
  value: string;
  options: AgentDropdownOption[];
  onChange: (value: string) => void;
  ariaLabel: string;
  icon?: string;
  placeholder?: string;
  emptyText?: string;
  searchPlaceholder?: string;
  footerText?: string;
  disabled?: boolean;
  searchable?: boolean;
  className?: string;
  title?: string;
}

export function AgentDropdown({
  value,
  options,
  onChange,
  ariaLabel,
  icon,
  placeholder = "",
  emptyText,
  searchPlaceholder = "",
  footerText,
  disabled = false,
  searchable = false,
  className = "",
  title,
}: AgentDropdownProps) {
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [activeIndex, setActiveIndex] = useState(0);
  const [menuPos, setMenuPos] = useState<{
    left: number;
    top?: number;
    bottom?: number;
    width: number;
    maxHeight: number;
  } | null>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const menuRef = useRef<HTMLDivElement>(null);
  const searchRef = useRef<HTMLInputElement>(null);

  const selected = options.find((option) => option.value === value);
  const showSearch = searchable || options.length > 8;
  const filtered = useMemo(() => {
    const keyword = query.trim().toLowerCase();
    if (!keyword) return options;
    return options.filter(
      (option) =>
        option.label.toLowerCase().includes(keyword) ||
        option.value.toLowerCase().includes(keyword) ||
        (option.hint ?? "").toLowerCase().includes(keyword)
    );
  }, [options, query]);

  const close = (restoreFocus = false) => {
    setOpen(false);
    setQuery("");
    if (restoreFocus) {
      window.requestAnimationFrame(() => triggerRef.current?.focus());
    }
  };

  const openMenu = () => {
    if (disabled || !triggerRef.current) return;
    const rect = triggerRef.current.getBoundingClientRect();
    const width = Math.min(
      320,
      Math.max(rect.width, 288),
      window.innerWidth - 16
    );
    const left = Math.min(
      Math.max(8, rect.left),
      window.innerWidth - width - 8
    );
    const spaceAbove = rect.top;
    const spaceBelow = window.innerHeight - rect.bottom;
    const openAbove = spaceAbove >= 200 || spaceAbove >= spaceBelow;
    const maxHeight = Math.min(
      440,
      Math.max(140, (openAbove ? spaceAbove : spaceBelow) - 12)
    );
    setMenuPos(
      openAbove
        ? {
            left,
            bottom: Math.max(8, window.innerHeight - rect.top + 6),
            width,
            maxHeight,
          }
        : {
            left,
            top: Math.min(window.innerHeight - 8, rect.bottom + 6),
            width,
            maxHeight,
          }
    );
    setQuery("");
    setActiveIndex(Math.max(0, options.findIndex((o) => o.value === value)));
    setOpen(true);
  };

  useEffect(() => {
    if (disabled && open) close();
  }, [disabled, open]);

  useEffect(() => {
    if (!open) return;
    if (showSearch) {
      window.requestAnimationFrame(() => searchRef.current?.focus());
    }
    const onPointerDown = (event: PointerEvent) => {
      const target = event.target as Node | null;
      if (!target) return;
      if (triggerRef.current?.contains(target)) return;
      if (menuRef.current?.contains(target)) return;
      close();
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.preventDefault();
        close(true);
      }
    };
    const onResize = () => close();
    const onScroll = (event: Event) => {
      if (menuRef.current?.contains(event.target as Node)) return;
      close();
    };
    document.addEventListener("pointerdown", onPointerDown, true);
    document.addEventListener("keydown", onKeyDown);
    window.addEventListener("resize", onResize);
    window.addEventListener("scroll", onScroll, true);
    return () => {
      document.removeEventListener("pointerdown", onPointerDown, true);
      document.removeEventListener("keydown", onKeyDown);
      window.removeEventListener("resize", onResize);
      window.removeEventListener("scroll", onScroll, true);
    };
  }, [open, showSearch]);

  useLayoutEffect(() => {
    if (!open || !menuRef.current) return;
    const el = menuRef.current;
    const rect = el.getBoundingClientRect();
    if (rect.left < 8 || rect.right > window.innerWidth - 8) {
      el.style.left = `${Math.min(
        Math.max(8, rect.left),
        Math.max(8, window.innerWidth - rect.width - 8)
      )}px`;
    }
  }, [open, query, filtered.length]);

  const selectOption = (nextValue: string) => {
    onChange(nextValue);
    close(true);
  };

  const handleSearchKeyDown = (event: React.KeyboardEvent<HTMLInputElement>) => {
    if (event.key === "ArrowDown") {
      event.preventDefault();
      setActiveIndex((index) =>
        filtered.length === 0 ? 0 : (index + 1) % filtered.length
      );
    } else if (event.key === "ArrowUp") {
      event.preventDefault();
      setActiveIndex((index) =>
        filtered.length === 0
          ? 0
          : (index - 1 + filtered.length) % filtered.length
      );
    } else if (event.key === "Enter") {
      event.preventDefault();
      const option = filtered[activeIndex];
      if (option) selectOption(option.value);
    }
  };

  return (
    <>
      <button
        ref={triggerRef}
        type="button"
        className={
          "agent-inline-select agent-dropdown__trigger" +
          (open ? " is-open" : "") +
          (selected ? "" : " is-empty") +
          (className ? " " + className : "")
        }
        aria-label={ariaLabel}
        aria-haspopup="listbox"
        aria-expanded={open}
        title={title}
        disabled={disabled}
        onClick={() => (open ? close() : openMenu())}
        onKeyDown={(event) => {
          if (event.key === "ArrowDown" || event.key === "ArrowUp") {
            event.preventDefault();
            if (!open) openMenu();
          }
        }}
      >
        {icon && <Icon name={icon} size={12} />}
        <span className="agent-dropdown__value">
          {selected ? selected.label : placeholder}
        </span>
      </button>
      {open &&
        menuPos &&
        createPortal(
          <div
            ref={menuRef}
            className="agent-dropdown__menu"
            role="listbox"
            aria-label={ariaLabel}
            style={{
              left: menuPos.left,
              top: menuPos.top,
              bottom: menuPos.bottom,
              width: menuPos.width,
              maxHeight: menuPos.maxHeight,
            }}
          >
            {showSearch && (
              <div className="agent-dropdown__search">
                <Icon name="search" size={12} />
                <input
                  ref={searchRef}
                  value={query}
                  placeholder={searchPlaceholder}
                  aria-label={searchPlaceholder || ariaLabel}
                  spellCheck={false}
                  onChange={(event) => {
                    setQuery(event.target.value);
                    setActiveIndex(0);
                  }}
                  onKeyDown={handleSearchKeyDown}
                />
              </div>
            )}
            <div className="agent-dropdown__list">
              {filtered.length === 0 ? (
                <div className="agent-dropdown__empty">
                  {emptyText || placeholder}
                </div>
              ) : (
                filtered.map((option, index) => {
                  const isSelected = option.value === value;
                  return (
                    <button
                      key={option.value}
                      type="button"
                      role="option"
                      aria-selected={isSelected}
                      className={
                        "agent-dropdown__item" +
                        (isSelected ? " is-selected" : "") +
                        (index === activeIndex ? " is-active" : "")
                      }
                      onMouseEnter={() => setActiveIndex(index)}
                      onClick={() => selectOption(option.value)}
                    >
                      <span className="agent-dropdown__item-main">
                        <span className="agent-dropdown__item-label">
                          {option.label}
                        </span>
                        {option.hint && option.hint !== option.label && (
                          <span className="agent-dropdown__item-hint">
                            {option.hint}
                          </span>
                        )}
                      </span>
                      {isSelected && <Icon name="check-circle" size={13} />}
                    </button>
                  );
                })
              )}
            </div>
            {footerText && (
              <div className="agent-dropdown__footer">{footerText}</div>
            )}
          </div>,
          document.body
        )}
    </>
  );
}
