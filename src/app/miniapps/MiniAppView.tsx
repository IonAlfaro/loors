/** Renders published interface components and follows the engine's output feed. */

import { useEffect, useId, useRef, useState } from "react";
import { invoke } from "../../lib/bridge";
import { translator, type Locale } from "../../translations/translate";
import type { MiniApp, PublishedValue } from "./model";
import { PublishedCanvas } from "./PublishedCanvas";
import { MiniAppLayout, type SendInput } from "./MiniAppLayout";
import { appIcons, readAppIcon } from "./appIcons";
import { Ellipsis, Pencil, EyeOff, LoaderCircle, CircleAlert, PanelsTopLeft } from "lucide-react";

import { useCloseOnOutsideClick } from "../../lib/useCloseOnOutsideClick";

const OUTPUT_PAGE = 16;

function useOutputFeed(appId: string) {
  const [outputs, setOutputs] = useState(() => new Map<string, PublishedValue[]>());
  const [error, setError] = useState("");
  useEffect(() => {
    let closed = false;
    let timer: number | undefined;
    let afterSeq = 0;
    const poll = async () => {
      try {
        let page: PublishedValue[];
        do {
          page = await invoke<PublishedValue[]>("list_miniapp_outputs", { appId, afterSeq });
          if (closed) return;
          if (page.length > 0) {
            afterSeq = page[page.length - 1].seq;
            const batch = page;
            setOutputs((previous) => {
              const next = new Map(previous);
              for (const output of batch) {
                next.set(output.port, [...(next.get(output.port) ?? []), output].slice(-100));
              }
              return next;
            });
          }
        } while (page.length === OUTPUT_PAGE);
        setError("");
      } catch (problem) {
        if (!closed) setError(problem instanceof Error ? problem.message : String(problem));
      }
      if (!closed) timer = window.setTimeout(poll, 2000);
    };
    void poll();
    return () => {
      closed = true;
      window.clearTimeout(timer);
    };
  }, [appId]);
  return { outputs, error };
}

export function MiniAppView({ app, locale, send, busy, onEdit, onHide, directories, chooseDirectory, folderError, workspace }: {
  app: MiniApp;
  locale: Locale;
  send: SendInput;
  busy: boolean;
  onEdit: () => Promise<void>;
  onHide: () => Promise<void>;
  folderError?: string;
  workspace?: string;
  directories?: Record<string, string>;
  chooseDirectory?: (input: string) => void;
}) {
  const L = translator(locale);
  const AppIcon = appIcons[readAppIcon(app.design.icon)];
  const { outputs, error } = useOutputFeed(app.id);
  const [actionError, setActionError] = useState("");
  const [menuOpen, setMenuOpen] = useState(false);
  const menu = useRef<HTMLDivElement>(null);
  const menuButton = useRef<HTMLButtonElement>(null);
  const menuId = useId();
  useCloseOnOutsideClick(menuOpen, menu, setMenuOpen);
  const problem = folderError || actionError || error;

  return (
    <section className="miniapp-screen" aria-label={app.name}>
      <header className="miniapp-screen-header">
        <span className="miniapp-screen-icon"><AppIcon size={22} aria-hidden="true" /></span>
        <h1 title={app.name}>{app.name}</h1>
        <div className="miniapp-screen-actions">
          {busy && <span className="miniapp-screen-status" role="status">
            <LoaderCircle size={14} aria-hidden="true" />{L("Running")}
          </span>}
          <div className="miniapp-screen-menu" ref={menu} onKeyDown={(event) => {
            if (event.key !== "Escape" || !menuOpen) return;
            event.stopPropagation();
            setMenuOpen(false);
            menuButton.current?.focus();
          }}>
            <button ref={menuButton} type="button" className="icon-btn" aria-label={L("Settings")}
              title={L("Settings")} aria-expanded={menuOpen} aria-controls={menuOpen ? menuId : undefined}
              onClick={() => setMenuOpen(!menuOpen)}><Ellipsis size={20} aria-hidden="true" /></button>
            {menuOpen && <div className="miniapp-menu-options" id={menuId}>
              {([{ label: L("Edit interface"), Icon: Pencil, action: onEdit },
                { label: L("Remove from sidebar"), Icon: EyeOff, action: onHide },
              ]).map(({ label, Icon, action }) =>
                <button key={label} type="button" onClick={async () => {
                  setMenuOpen(false);
                  menuButton.current?.focus();
                  try { await action(); }
                  catch (error) { setActionError(error instanceof Error ? error.message : String(error)); }
                }}><Icon size={16} aria-hidden="true" />{label}</button>)}
            </div>}
          </div>
        </div>
      </header>
      {problem && <p role="alert" className="miniapp-screen-alert"><CircleAlert size={17} aria-hidden="true" />{problem}</p>}
      <PublishedCanvas>
        {app.design.widgets.length ? (
          <MiniAppLayout app={app} outputs={outputs} busy={busy} L={L} directories={directories}
            chooseDirectory={chooseDirectory} workspace={workspace} send={async (id, payload) => {
              const sent = await send(id, payload);
              setActionError(sent ? "" : L("The workflow could not start."));
              return sent;
            }} />
        ) : (
          <div className="miniapp-screen-empty">
            <PanelsTopLeft size={28} aria-hidden="true" />
            <p>{L("This application has no components yet.")}</p>
            <button type="button" className="btn-secondary" onClick={() => {
              void onEdit().catch((error) => setActionError(error instanceof Error ? error.message : String(error)));
            }}>{L("Edit interface")}</button>
          </div>
        )}
      </PublishedCanvas>
    </section>
  );
}
