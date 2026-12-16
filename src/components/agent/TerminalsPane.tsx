import { useEffect, useState } from "react";
import { Square, X } from "lucide-react";
import { invoke } from "../../lib/bridge";
import type { BgTask } from "./backgroundTasks";

/** The commands the agent left running in the background, with their output. */
export function TerminalsPane({ sessionId, locale }: { sessionId: string; locale: string }) {
  const es = locale === "es";
  const [tasks, setTasks] = useState<BgTask[]>([]);

  useEffect(() => {
    let stopped = false;
    let timer: number | undefined;
    setTasks([]);
    const tick = async () => {
      const next = await invoke<BgTask[]>("list_bg_tasks", { sessionId }).catch(() => []);
      if (stopped) return;
      setTasks(Array.isArray(next) ? next : []);
      timer = window.setTimeout(tick, 1000);
    };
    void tick();
    return () => {
      stopped = true;
      window.clearTimeout(timer);
    };
  }, [sessionId]);

  const dismiss = (taskId: string | null) => {
    void invoke("dismiss_bg_tasks", { sessionId, taskId });
    setTasks((current) => current.filter((task) => task.running || (taskId !== null && task.id !== taskId)));
  };

  if (tasks.length === 0) {
    return (
      <div className="workbench-pane terminals-empty">
        {es ? "El agente no ha dejado ningún comando en segundo plano." : "The agent has not left any command running in the background."}
      </div>
    );
  }
  return (
    <div className="workbench-pane terminals-pane">
      {tasks.some((task) => !task.running) && (
        <button type="button" className="btn-mini terminals-clear" onClick={() => dismiss(null)}>
          {es ? "Limpiar terminados" : "Clear finished"}
        </button>
      )}
      {[...tasks].reverse().map((task) => (
        <details key={task.id} className="terminal-card" open={task.running || undefined}>
          <summary>
            <span className={`terminal-state ${task.running ? "is-running" : task.exitCode === 0 ? "is-ok" : "is-failed"}`}>
              {task.running ? (es ? "En marcha" : "Running") : task.exitCode === null ? (es ? "Detenido" : "Stopped") : `exit ${task.exitCode}`}
            </span>
            <code className="truncate-text" title={task.command}>{task.command}</code>
            <span className="terminal-elapsed tabular-nums">{task.elapsedSecs}s</span>
            {!task.running && (
              <button
                type="button"
                className="icon-btn"
                title={es ? "Quitar de la lista" : "Remove from the list"}
                aria-label={es ? "Quitar de la lista" : "Remove from the list"}
                onClick={(event) => {
                  event.preventDefault();
                  dismiss(task.id);
                }}
              >
                <X size={12} />
              </button>
            )}
            {task.running && (
              <button
                type="button"
                className="icon-btn"
                title={es ? "Detener" : "Stop"}
                aria-label={es ? "Detener" : "Stop"}
                onClick={(event) => {
                  event.preventDefault();
                  void invoke("stop_bg_task", { sessionId, taskId: task.id });
                }}
              >
                <Square size={12} />
              </button>
            )}
          </summary>
          <pre className="terminal-output">{task.output || (es ? "(sin salida todavía)" : "(no output yet)")}</pre>
        </details>
      ))}
    </div>
  );
}
