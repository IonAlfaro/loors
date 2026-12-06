

import { WorkspaceField } from "../helpers";
import type { InspectorCtx } from "../nodeView";

export function WorkspaceSection({ ctx }: { ctx: InspectorCtx }) {
  const { locale, L, updateNodeConfig, cfg, node } = ctx;
  return (
    <>
          <>
            <WorkspaceField
              label={L("Project folder (Workspace)", "Carpeta del proyecto (Workspace)")}
              value={String(cfg.path ?? "")}
              placeholder={L("e.g. C:\\Users\\...\\my-project", "Ej: C:\\Users\\...\\mi-proyecto")}
              onChange={(val) => updateNodeConfig(node.id, { path: val })}
            />
            <label className="check-inline">
              <input
                type="checkbox"
                checked={cfg.inlineExec === true}
                onChange={(e) =>
                  updateNodeConfig(node.id, { inlineExec: e.target.checked })
                }
              />
              <span>{L("Use as inline step (show exec ports)", "Usar como paso en línea (mostrar puertos exec)")}</span>
            </label>
            <div className="hw-note">
              {locale === "es" ? (
                <>
                  Dos formas de usarlo:
                  <br />• <strong>Enchufable</strong>: conecta su puerto <code>workspace</code> al puerto <code>workspace</code> de un Agent, Shell o RAG.
                  <br />• <strong>En línea</strong>: activa el check arriba para encadenar <code>exec → exec</code>.
                </>
              ) : (
                <>
                  Two ways to use it:
                  <br />• <strong>Pluggable</strong>: connect its <code>workspace</code> port to the <code>workspace</code> port of an Agent, Shell, or RAG node.
                  <br />• <strong>Inline</strong>: enable the toggle above to chain <code>exec → exec</code>.
                </>
              )}
            </div>
          </>
    </>
  );
}
