

import { WorkspaceField } from "../helpers";
import type { InspectorCtx } from "../nodeView";

export function ShellSection({ ctx }: { ctx: InspectorCtx }) {
  const { L, updateNodeConfig, cfg, node } = ctx;
  return (
    <>
          <>
            <label className="field">
              <span>{L("Command", "Comando")}</span>
              <input
                type="text"
                value={String(cfg.command ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { command: e.target.value })
                }
              />
            </label>
            <label className="field">
              <span>Docker Image (Sandbox opcional)</span>
              <input
                type="text"
                placeholder={L("Empty = local host · e.g. ubuntu:24.04 or rust:1.85", "Vacío = host local · Ej.: ubuntu:24.04 o rust:1.85")}
                value={String(cfg.dockerImage ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { dockerImage: e.target.value })
                }
              />
            </label>
            <label className="field">
              <span>Timeout (segundos)</span>
              <input
                type="number"
                min="5"
                value={Number(cfg.timeoutSec ?? 120)}
                onChange={(e) =>
                  updateNodeConfig(node.id, {
                    timeoutSec: Number(e.target.value),
                  })
                }
              />
            </label>
            <WorkspaceField
              label={L("Workspace override (optional, multi-project)", "Workspace override (opcional, multi-proyecto)")}
              value={String(cfg.workspace ?? "")}
              placeholder={L("Empty = inherit from Task Input", "Vacío = heredar de Task Input")}
              onChange={(val) => updateNodeConfig(node.id, { workspace: val })}
            />
          </>
    </>
  );
}
