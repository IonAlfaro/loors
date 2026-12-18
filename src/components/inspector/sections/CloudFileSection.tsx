import { AccountOptions } from "../AccountOptions";
import type { InspectorCtx } from "../nodeView";

export function CloudFileSection({ ctx }: { ctx: InspectorCtx }) {
  const { L, cfg, node, updateNodeConfig } = ctx;
  const set = (key: string, value: string) => updateNodeConfig(node.id, { [key]: value });
  const upload = cfg.operation === "upload";
  return (
    <>
      <label className="field">
        <span>{L("Account (Microsoft 365 or Google)", "Cuenta (Microsoft 365 o Google)")}</span>
        <input list="loors-accounts" value={String(cfg.connection ?? "")} onChange={(e) => set("connection", e.target.value)} />
        <AccountOptions />
      </label>
      <label className="field">
        <span>{L("What to do", "Qué hacer")}</span>
        <select value={upload ? "upload" : "download"} onChange={(e) => set("operation", e.target.value)}>
          <option value="download">{L("Download a file into the workspace", "Descargar un fichero a la carpeta de trabajo")}</option>
          <option value="upload">{L("Upload a workspace file", "Subir un fichero de la carpeta de trabajo")}</option>
        </select>
      </label>
      <label className="field">
        <span>
          {upload
            ? L("Link to the folder (or to the file to replace)", "Enlace a la carpeta (o al fichero que se reemplaza)")
            : L("Link to the file", "Enlace al fichero")}
        </span>
        <input value={String(cfg.path ?? "")} placeholder="https://…sharepoint.com/:f:/… · https://drive.google.com/…" onChange={(e) => set("path", e.target.value)} />
      </label>
      <label className="field">
        <span>{upload ? L("File to upload (in the workspace)", "Fichero que se sube (en la carpeta de trabajo)") : L("Save as (in the workspace)", "Guardar como (en la carpeta de trabajo)")}</span>
        <input value={String(cfg.localPath ?? "")} placeholder="facturas/factura.pdf" onChange={(e) => set("localPath", e.target.value)} />
      </label>
      {upload && (
        <label className="field">
          <span>{L("Name in the folder (blank = same name)", "Nombre en la carpeta (vacío = el mismo)")}</span>
          <input value={String(cfg.fileName ?? "")} onChange={(e) => set("fileName", e.target.value)} />
        </label>
      )}
      <p className="mcp-settings-note">
        {L(
          "A file with the same name is replaced. Files up to 50 MiB.",
          "Un fichero con el mismo nombre se reemplaza. Hasta 50 MiB.",
        )}
      </p>
    </>
  );
}
