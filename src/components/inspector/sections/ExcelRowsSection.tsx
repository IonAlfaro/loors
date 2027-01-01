/** Inspector section of the node that works on the rows of a spreadsheet. */

import { CONNECTED_ACCOUNTS_ENABLED } from "../../../lib/experimentalFeatures";
import { AccountOptions } from "../AccountOptions";
import { VarInserter } from "../helpers";
import type { InspectorCtx } from "../nodeView";

export function ExcelRowsSection({ ctx }: { ctx: InspectorCtx }) {
  const { L, cfg, node, updateNodeConfig } = ctx;
  const set = (key: string, value: string) => updateNodeConfig(node.id, { [key]: value });
  const remote = String(cfg.connection ?? "").trim() !== "";
  return (
    <>
      {(CONNECTED_ACCOUNTS_ENABLED || remote) && (
        <label className="field">
          <span>{L("Microsoft 365 or Google account (blank = a file in the workspace)")}</span>
          <input list="loors-accounts" value={String(cfg.connection ?? "")} onChange={(e) => set("connection", e.target.value)} />
          <AccountOptions />
        </label>
      )}
      <label className="field">
        <span>
          {remote
            ? L("Link to the workbook in OneDrive or SharePoint, or to the Google Sheet")
            : L("Workbook (.xlsx that already exists)")}
        </span>
        <input value={String(cfg.path ?? "")} placeholder={remote ? "https://…sharepoint.com/:x:/… · https://docs.google.com/spreadsheets/d/…" : L("log.xlsx")} onChange={(e) => set("path", e.target.value)} />
      </label>
      <label className="field">
        <span>{L("Rows (JSON object or list)")}</span>
        <textarea rows={4} value={String(cfg.sourceTemplate ?? "{{agent_output}}")} onChange={(e) => set("sourceTemplate", e.target.value)} />
      </label>
      <VarInserter onInsert={(sourceTemplate) => set("sourceTemplate", sourceTemplate)} />
      <label className="field">
        <span>{L("Sheet (blank = the first one)")}</span>
        <input value={String(cfg.sheet ?? "")} onChange={(e) => set("sheet", e.target.value)} />
      </label>
      <label className="field">
        <span>{L("Key column (blank = always add)")}</span>
        <input value={String(cfg.keyColumn ?? "")} placeholder={L("e.g. Invoice")} onChange={(e) => set("keyColumn", e.target.value)} />
      </label>
      <p className="mcp-settings-note">
        {L("The names in the data must match the first row of the sheet. With a key column, a row whose key is already there is updated.")}
      </p>
    </>
  );
}
