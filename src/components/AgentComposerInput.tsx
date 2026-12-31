// The agent message field with keyboard and attachment handling.

import { useEffect, useId, useRef, useState, type KeyboardEvent, type Ref } from "react";
import { matchingCommands, suggestingAt, withSuggestion, type Suggesting } from "../lib/composerSuggestions";
import type { AgentCommand } from "../types/graph";

interface Props {
  inputRef?: Ref<HTMLTextAreaElement>;
  value: string;
  placeholder: string;
  label: string;
  onChange: (value: string) => void;
  onFiles: (files: FileList) => void;
  onSend: () => void;
  /** The commands for `/` and the files for `@`; without them nothing is suggested. */
  loadCommands?: () => Promise<AgentCommand[]>;
  findFiles?: (query: string) => Promise<string[]>;
  describe?: (command: AgentCommand) => string;
}

interface Item {
  value: string;
  hint: string;
  description: string;
}

const MAX_ITEMS = 8;

export function AgentComposerInput({ inputRef, value, placeholder, label, onChange, onFiles, onSend, loadCommands, findFiles, describe }: Props) {
  const composing = useRef(false);
  const area = useRef<HTMLTextAreaElement | null>(null);
  const [at, setAt] = useState<Suggesting | null>(null);
  const [items, setItems] = useState<Item[]>([]);
  const [active, setActive] = useState(0);
  const listId = useId();
  const sources = useRef({ loadCommands, findFiles, describe });
  useEffect(() => { sources.current = { loadCommands, findFiles, describe }; });

  // Sent, cleared or changed from outside: what was being written is no longer there.
  const shown = at !== null && value.length > at.start ? at : null;
  const kind = shown?.kind;
  const query = shown?.query ?? "";
  useEffect(() => {
    if (!kind) { setItems([]); return; }
    let current = true;
    const show = (found: Item[]) => {
      if (!current) return;
      setItems(found.slice(0, MAX_ITEMS));
      setActive(0);
    };
    const { loadCommands, findFiles, describe } = sources.current;
    const look = () => {
      const found = kind === "command"
        ? loadCommands?.().then((commands) => matchingCommands(commands, query)
          .map((command) => ({ value: command.name, hint: command.hint, description: describe?.(command) ?? command.description })))
        : findFiles?.(query).then((files) => files.map((file) => ({ value: file.replace(/\\/g, "/"), hint: "", description: "" })));
      found?.then(show, () => show([]));
    };
    const timer = setTimeout(look, kind === "file" ? 120 : 0);
    return () => { current = false; clearTimeout(timer); };
  }, [kind, query]);

  const open = shown !== null && items.length > 0;
  const choose = (item: Item) => {
    const input = area.current;
    if (!shown || !input) return;
    const next = withSuggestion(value, input.selectionStart, shown, item.value);
    setAt(null);
    onChange(next.text);
    requestAnimationFrame(() => {
      input.focus();
      input.setSelectionRange(next.caret, next.caret);
    });
  };
  /** Keys that move in the list or take from it; `true` when it was one of those. */
  const handledByList = (event: KeyboardEvent) => {
    if (!open) return false;
    if (event.key === "Escape") {
      setAt(null);
      // Escape also closes panels of the page.
      event.stopPropagation();
    } else if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      setActive((now) => (now + (event.key === "ArrowDown" ? 1 : items.length - 1)) % items.length);
    } else if (event.key === "Tab" || (event.key === "Enter" && !event.shiftKey && items[active].value !== query)) {
      choose(items[active]);
    } else {
      return false;
    }
    event.preventDefault();
    return true;
  };
  return <div className="composer-suggest-anchor">
    {open && (
      <ul className="composer-suggest" role="listbox" id={listId} aria-label={label}>
        {items.map((item, index) => (
          <li key={item.value} id={`${listId}-${index}`} role="option" aria-selected={index === active}
            onMouseDown={(event) => { event.preventDefault(); choose(item); }} onMouseEnter={() => setActive(index)}>
            <code>{kind === "command" ? "/" : ""}{item.value}{item.hint && <span className="muted"> {item.hint}</span>}</code>
            {item.description && <span className="muted truncate-text">{item.description}</span>}
          </li>
        ))}
      </ul>
    )}
    <textarea
      ref={(element) => {
        area.current = element;
        if (typeof inputRef === "function") inputRef(element);
        else if (inputRef) inputRef.current = element;
      }}
      rows={1}
      aria-label={label}
      aria-autocomplete="list"
      aria-controls={open ? listId : undefined}
      aria-activedescendant={open ? `${listId}-${active}` : undefined}
      placeholder={placeholder}
      value={value}
      onChange={e => {
        onChange(e.target.value);
        setAt(suggestingAt(e.target.value, e.target.selectionStart));
      }}
      onBlur={() => setAt(null)}
      onCompositionStart={() => { composing.current = true; }}
      onCompositionEnd={() => { composing.current = false; }}
      onPaste={e => {
        if (e.clipboardData.files.length > 0) {
          e.preventDefault();
          onFiles(e.clipboardData.files);
        }
      }}
      onKeyDown={e => {
        if (composing.current || e.nativeEvent.isComposing || e.keyCode === 229) return;
        if (handledByList(e) || e.key !== "Enter" || e.shiftKey) return;
        e.preventDefault();
        if (!e.repeat) onSend();
      }}
    />
  </div>;
}
