import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { ChevronRight, Square, X } from "lucide-react";
import { ignoreFailure, invoke } from "../../lib/bridge";
import type { BgTask } from "./backgroundTasks";
import { tr, type Locale } from "../../translations/translate.ts";

/** Colour and cursor sequences; the pane shows plain text. */
// eslint-disable-next-line no-control-regex -- matching the escape character is the point
const ANSI = /\u001b(?:\[[0-?]*[ -/]*[@-~]|\][^\u0007]*\u0007|[@-_])/g;
const STDERR = "[stderr] ";

function TerminalCard({ task, locale, onStop, onDismiss }: {
  task: BgTask;
  locale: Locale;
  onStop: () => void;
  onDismiss: () => void;
}) {
  // A running command starts open; after that the user decides.
  const [open, setOpen] = useState(task.running);
  const screen = useRef<HTMLDivElement>(null);
  const follow = useRef(true);
  useLayoutEffect(() => {
    const node = screen.current;
    if (node && follow.current) node.scrollTop = node.scrollHeight;
  }, [task.output, open]);

  const state = task.running ? "is-running" : task.exitCode === 0 ? "is-ok" : "is-failed";
  const status = task.running
    ? (tr(locale, "running"))
    : task.exitCode === null ? (tr(locale, "stopped")) : `exit ${task.exitCode}`;
  const lines = task.output ? task.output.replace(ANSI, "").split("\n") : [];

  return (
    <section className={`terminal-window ${state}`}>
      <header className="terminal-bar">
        <button type="button" className="terminal-toggle" aria-expanded={open} title={task.command} onClick={() => setOpen(!open)}>
          <ChevronRight size={12} className="terminal-chevron" />
          <span className="terminal-led" aria-hidden="true" />
          <span className="terminal-title">{task.command}</span>
        </button>
        <span className="terminal-meta tabular-nums">{status} · {task.elapsedSecs}s</span>
        {task.running ? (
          <button type="button" className="terminal-action" title={tr(locale, "Stop")} aria-label={tr(locale, "Stop")} onClick={onStop}>
            <Square size={11} />
          </button>
        ) : (
          <button type="button" className="terminal-action" title={tr(locale, "Remove from the list")} aria-label={tr(locale, "Remove from the list")} onClick={onDismiss}>
            <X size={12} />
          </button>
        )}
      </header>
      {open && (
        <div
          className="terminal-screen"
          ref={screen}
          onScroll={(event) => {
            const node = event.currentTarget;
            follow.current = node.scrollHeight - node.scrollTop - node.clientHeight < 24;
          }}
        >
          <div className="terminal-command"><span aria-hidden="true">$ </span>{task.command}</div>
          {lines.map((line, index) => line.startsWith(STDERR)
            ? <div key={index} className="terminal-stderr">{line.slice(STDERR.length)}</div>
            : <div key={index}>{line || " "}</div>)}
          {task.running && <span className="terminal-cursor" aria-hidden="true" />}
        </div>
      )}
    </section>
  );
}

/** The commands the agent left running in the background, with their output. */
export function TerminalsPane({ sessionId, locale }: { sessionId: string; locale: Locale }) {
  const [tasks, setTasks] = useState<BgTask[]>([]);

  useEffect(() => {
    let stopped = false;
    let timer: number | undefined;
    setTasks([]);
    const tick = async () => {
      const next = await invoke<BgTask[]>("list_bg_tasks", { sessionId }).catch(() => null);
      if (stopped) return;
      // A failed reading says nothing about the commands: keep showing the last ones.
      if (Array.isArray(next)) setTasks(next);
      timer = window.setTimeout(tick, 1000);
    };
    void tick();
    return () => {
      stopped = true;
      window.clearTimeout(timer);
    };
  }, [sessionId]);

  const dismiss = (taskId: string | null) => {
    void invoke("dismiss_bg_tasks", { sessionId, taskId }).catch(ignoreFailure("dismiss background task"));
    setTasks((current) => current.filter((task) => task.running || (taskId !== null && task.id !== taskId)));
  };

  if (tasks.length === 0) {
    return (
      <div className="workbench-pane terminals-empty">
        {tr(locale, "The agent has not left any command running in the background.")}
      </div>
    );
  }
  return (
    <div className="workbench-pane terminals-pane">
      {tasks.some((task) => !task.running) && (
        <button type="button" className="btn-mini terminals-clear" onClick={() => dismiss(null)}>
          {tr(locale, "Clear finished")}
        </button>
      )}
      {[...tasks].reverse().map((task) => (
        <TerminalCard
          key={task.id}
          task={task}
          locale={locale}
          onStop={() => void invoke("stop_bg_task", { sessionId, taskId: task.id }).catch(ignoreFailure("stop background task"))}
          onDismiss={() => dismiss(task.id)}
        />
      ))}
    </div>
  );
}
