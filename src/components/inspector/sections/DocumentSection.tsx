/** Inspector section of the nodes that read or create a document. */

import { startingConfig } from "../../../types/graph";
import { VarInserter } from "../helpers";
import type { InspectorCtx } from "../nodeView";

export function DocumentSection({ ctx }: { ctx: InspectorCtx }) {
  const { readsDocument, L, cfg, node, locale, updateNodeConfig, createsDocument, createsTable } = ctx;
  return (
    <>
      <label className="field">
        <span>{readsDocument ? L("Document path") : L("Output path")}</span>
        <input
          value={String(cfg.path ?? "")}
          placeholder={readsDocument ? L("report.docx") : String(startingConfig(node.data.kind, locale).path)}
          onChange={(e) => updateNodeConfig(node.id, { path: e.target.value })}
        />
      </label>
      {readsDocument && (
        <>
          <VarInserter onInsert={(path) => updateNodeConfig(node.id, { path })} />
          <div className="u-grid-2">
            <label className="field">
              <span>{L("Start page (0 = all)")}</span>
              <input
                type="number"
                min={0}
                value={Number(cfg.startPage ?? 0)}
                onChange={(e) =>
                  updateNodeConfig(node.id, { startPage: Math.max(0, Number(e.target.value)) })
                }
              />
            </label>
            <label className="field">
              <span>{L("End page (0 = end)")}</span>
              <input
                type="number"
                min={0}
                value={Number(cfg.endPage ?? 0)}
                onChange={(e) =>
                  updateNodeConfig(node.id, { endPage: Math.max(0, Number(e.target.value)) })
                }
              />
            </label>
          </div>
          <label className="field">
            <span>{L("Render pages as images (PDF, for vision models)")}</span>
            <input
              type="checkbox"
              checked={cfg.renderPages === true}
              onChange={(e) => updateNodeConfig(node.id, { renderPages: e.target.checked })}
            />
            <small>{L("The output is a JSON list of image paths. Feed it to a For Each node and use {{item}} as the image of the next model node. Needs pdftoppm (poppler-utils).")}</small>
          </label>
          {cfg.renderPages === true && (
            <div className="u-grid-2">
              <label className="field">
                <span>{L("Resolution (dpi, 50–300)")}</span>
                <input
                  type="number"
                  min={50}
                  max={300}
                  value={Number(cfg.dpi ?? 150)}
                  onChange={(e) => updateNodeConfig(node.id, { dpi: Math.min(300, Math.max(50, Number(e.target.value))) })}
                />
              </label>
              <label className="field">
                <span>{L("Pages folder")}</span>
                <input
                  type="text"
                  placeholder=".loors/pages/{{run_id}}"
                  value={String(cfg.pagesDir ?? "")}
                  onChange={(e) => updateNodeConfig(node.id, { pagesDir: e.target.value })}
                />
              </label>
            </div>
          )}
        </>
      )}
      {createsDocument && (
        <>
          <label className="field">
            <span>{L("JSON source")}</span>
            <textarea
              rows={4}
              value={String(cfg.sourceTemplate ?? "{{agent_output}}")}
              onChange={(e) => updateNodeConfig(node.id, { sourceTemplate: e.target.value })}
            />
          </label>
          <VarInserter onInsert={(sourceTemplate) => updateNodeConfig(node.id, { sourceTemplate })} />
          <details className="inspector-disclosure">
            <summary>{L("Input example")}</summary>
            <pre>{JSON.stringify(createsTable
              ? [{ id: 42, title: L("Report") }]
              : { title: L("Report"), sections: [{
                heading: L("Results"),
                paragraphs: [L("Summary of the period.")],
                table: { headers: [L("Metric"), L("Value")], rows: [["Total", "42"]] },
              }] }, null, 2)}</pre>
          </details>
        </>
      )}
      {createsTable && (
        <label className="field">
          <span>{L("Columns in order (one key per line)")}</span>
          <textarea
            rows={3}
            placeholder={L("Blank uses all keys")}
            value={String(cfg.columnKeys ?? "")}
            onChange={(e) => updateNodeConfig(node.id, { columnKeys: e.target.value })}
          />
        </label>
      )}
      {node.data.kind === "create_csv" && (
        <label className="field">
          <span>{L("Separator")}</span>
          <select
            value={String(cfg.separator || ",")}
            onChange={(e) => updateNodeConfig(node.id, { separator: e.target.value })}
          >
            <option value=",">{L("Comma (,)")}</option>
            <option value=";">{L("Semicolon (;), decimals with a comma")}</option>
          </select>
          <small>{L("Excel in Spanish and most European languages opens the semicolon one in columns.")}</small>
        </label>
      )}
      {(node.data.kind === "create_word" || node.data.kind === "create_excel") && (
        <>
          <label className="field">
            <span>{L("Template (.docx / .xlsx in the project folder)")}</span>
            <input
              type="text"
              placeholder={L("templates/invoice.docx")}
              value={String(cfg.templatePath ?? "")}
              onChange={(e) => updateNodeConfig(node.id, { templatePath: e.target.value })}
            />
            <small>{L("With a template, the JSON source must be an object whose values fill {{name}} placeholders. In Word, a table row with {{#each lines}} repeats per item ({{item.field}}, {{index}}). In Excel, {{total|number}} makes a number cell.")}</small>
          </label>
          <label className="field">
            <span>{L("Allow missing values (leave them blank)")}</span>
            <input
              type="checkbox"
              checked={cfg.allowMissing === true}
              onChange={(e) => updateNodeConfig(node.id, { allowMissing: e.target.checked })}
            />
          </label>
        </>
      )}
    </>
  );
}
