/** Inspector section of the Google Drive and OneDrive nodes. */

import { AccountOptions } from "../AccountOptions";
import type { InspectorCtx } from "../nodeView";

export function CloudFileSection({ ctx }: { ctx: InspectorCtx }) {
  const { L, cfg, node, updateNodeConfig } = ctx;
  const set = (key: string, value: string) => updateNodeConfig(node.id, { [key]: value });
  const upload = cfg.operation === "upload";
  return (
    <>
      <label className="field">
        <span>{L("Account (Microsoft 365 or Google)")}</span>
        <input list="loors-accounts" value={String(cfg.connection ?? "")} onChange={(e) => set("connection", e.target.value)} />
        <AccountOptions />
      </label>
      <label className="field">
        <span>{L("What to do")}</span>
        <select value={upload ? "upload" : "download"} onChange={(e) => set("operation", e.target.value)}>
          <option value="download">{L("Download a file into the workspace")}</option>
          <option value="upload">{L("Upload a workspace file")}</option>
        </select>
      </label>
      <label className="field">
        <span>
          {upload
            ? L("Link to the folder (or to the file to replace)")
            : L("Link to the file")}
        </span>
        <input value={String(cfg.path ?? "")} placeholder="https://…sharepoint.com/:f:/… · https://drive.google.com/…" onChange={(e) => set("path", e.target.value)} />
      </label>
      <label className="field">
        <span>{upload ? L("File to upload (in the workspace)") : L("Save as (in the workspace)")}</span>
        <input value={String(cfg.localPath ?? "")} placeholder={L("invoices/invoice.pdf")} onChange={(e) => set("localPath", e.target.value)} />
      </label>
      {upload && (
        <label className="field">
          <span>{L("Name in the folder (blank = same name)")}</span>
          <input value={String(cfg.fileName ?? "")} onChange={(e) => set("fileName", e.target.value)} />
        </label>
      )}
      <p className="mcp-settings-note">
        {L("A file with the same name is replaced. Files up to 50 MiB.")}
      </p>
    </>
  );
}
