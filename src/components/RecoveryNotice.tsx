import { useEffect, useRef, useState } from "react";
import { invoke, isTauriDesktop } from "../lib/bridge";
import { AlertTriangle, RefreshCw } from "lucide-react";
import { ModalBackdrop } from "./ModalBackdrop";

type RecoveryInventory = {
  valid: number;
  unreadable: number;
  unbound: number;
  creation_without_identity: number;
  stored_bytes: number;
  capacity_reached: boolean;
  incomplete: boolean;
};

function parseRecoveryInventory(value: unknown): RecoveryInventory | null {
  if (value === null) return null;
  if (typeof value !== "object" || value === null) throw new Error("Invalid recovery inventory");
  const { valid, unreadable, unbound, creation_without_identity, stored_bytes, capacity_reached, incomplete } = value as Record<string, unknown>;
  if (typeof valid !== "number" || !Number.isSafeInteger(valid) || valid < 0 ||
      typeof unreadable !== "number" || !Number.isSafeInteger(unreadable) || unreadable < 0 ||
      valid + unreadable > 2048 || typeof incomplete !== "boolean" ||
      typeof unbound !== "number" || !Number.isSafeInteger(unbound) || unbound < 0 || unbound > valid ||
      typeof creation_without_identity !== "number" || !Number.isSafeInteger(creation_without_identity) ||
      creation_without_identity < 0 || creation_without_identity > unbound ||
      typeof stored_bytes !== "number" || !Number.isSafeInteger(stored_bytes) || stored_bytes < 0 ||
      typeof capacity_reached !== "boolean") {
    throw new Error("Invalid recovery inventory");
  }
  return { valid, unreadable, unbound, creation_without_identity, stored_bytes, capacity_reached, incomplete };
}

type RecoveryGroup = { id: string; ordinal: number; proposed: number };

function parseRecoveryGroup(value: unknown): RecoveryGroup | null {
  if (value === null) return null;
  if (typeof value !== "object" || value === null) throw new Error("Invalid recovery group");
  const { id, ordinal, proposed } = value as Record<string, unknown>;
  if (typeof id !== "string" || !/^[0-9a-f]{32}$/.test(id) ||
      typeof ordinal !== "number" || !Number.isSafeInteger(ordinal) ||
      typeof proposed !== "number" || !Number.isSafeInteger(proposed) ||
      ordinal < 1 || ordinal > proposed || proposed > 512) throw new Error("Invalid recovery group");
  return { id, ordinal, proposed };
}

type RecoveryEntry = {
  id: string;
  relative: string | null;
  status: "unverified" | "unreadable";
  operation: "create" | "delete" | "replace" | null;
  identity_bound: boolean;
  has_original: boolean;
  group: RecoveryGroup | null;
};

function parseRecoveryListing(value: unknown): { inventory: RecoveryInventory; entries: RecoveryEntry[] } {
  if (typeof value !== "object" || value === null) throw new Error("Invalid recovery listing");
  const raw = value as Record<string, unknown>;
  const inventory = parseRecoveryInventory(raw.inventory);
  if (!inventory || !Array.isArray(raw.entries) || raw.entries.length !== inventory.valid + inventory.unreadable) {
    throw new Error("Invalid recovery listing");
  }
  const ids = new Set<string>();
  let valid = 0;
  let unbound = 0;
  const entries = raw.entries.map((entry: unknown): RecoveryEntry => {
    if (typeof entry !== "object" || entry === null) throw new Error("Invalid recovery entry");
    const { id, relative, status, operation, identity_bound, has_original, group: rawGroup } = entry as Record<string, unknown>;
    const group = parseRecoveryGroup(rawGroup);
    if (typeof id !== "string" || !/^loors-recovery-[0-9a-f]{32}\.bin$/.test(id) || ids.has(id)) {
      throw new Error("Invalid recovery ID");
    }
    ids.add(id);
    if (status === "unverified" && typeof relative === "string" && relative.length > 0 && relative.length <= 240 &&
        (operation === "create" || operation === "delete" || operation === "replace") &&
        typeof identity_bound === "boolean" && has_original === (operation !== "create")) {
      valid++;
      if (!identity_bound) unbound++;
      return { id, relative, status, operation, identity_bound, has_original, group };
    }
    if (status === "unreadable" && relative === null && operation === null &&
        identity_bound === false && has_original === false && group === null) {
      return { id, relative, status, operation, identity_bound, has_original, group };
    }
    throw new Error("Invalid recovery entry");
  });
  if (valid !== inventory.valid || unbound !== inventory.unbound) throw new Error("Invalid recovery counts");
  // Group metadata describes association, not completion: a journal
  // may precede a failed write or represent an interrupted creation.
  entries.sort((a, b) => {
    if (a.group && b.group) return a.group.id.localeCompare(b.group.id) ||
      b.group.ordinal - a.group.ordinal || a.id.localeCompare(b.id);
    return a.group ? -1 : b.group ? 1 : a.id.localeCompare(b.id);
  });
  return { inventory, entries };
}

type RecoveryBatchStep = {
  id: string;
  relative: string;
  ordinal: number;
  inverse: "create" | "replace" | "delete";
  status: string;
  current_sha256: string | null;
  restored_sha256: string | null;
};
type RecoveryBatchReview = { groupId: string; fingerprint: string; status: string; steps: RecoveryBatchStep[] };
type RecoveryBatchOutcome = { status: string; steps: RecoveryBatchStep[] };

const recoveryBatchStates = new Set([
  "ready_for_recheck", "already_restored", "incomplete_group", "incomplete_inventory",
  "ambiguous_group", "needs_review", "project_mismatch", "unavailable", "plan_changed",
  "capacity_unavailable", "cancelled", "restored", "partial", "stopped",
]);
const recoveryBatchStepStates = new Set([
  "replacement_present", "already_restored", "original_intact", "needs_review",
  "project_mismatch", "unavailable", "restored", "not_attempted", "unverified_failure", "cancelled",
]);
function parseRecoveryBatchOutcome(value: unknown): RecoveryBatchOutcome {
  if (typeof value !== "object" || value === null) throw new Error("Invalid batch outcome");
  const { status, steps } = value as Record<string, unknown>;
  if (typeof status !== "string" || !recoveryBatchStates.has(status) ||
      !Array.isArray(steps) || steps.length > 512) throw new Error("Invalid batch outcome");
  const ids = new Set<string>();
  const ordinals = new Set<number>();
  const hash = (v: unknown): v is string | null => v === null || (typeof v === "string" && /^[0-9a-f]{64}$/.test(v));
  const parsed = steps.map((step: unknown): RecoveryBatchStep => {
    if (typeof step !== "object" || step === null) throw new Error("Invalid batch step");
    const { id, relative, ordinal, inverse, status, current_sha256, restored_sha256 } = step as Record<string, unknown>;
    if (typeof id !== "string" || !/^loors-recovery-[0-9a-f]{32}\.bin$/.test(id) || ids.has(id) ||
        typeof relative !== "string" || !relative || relative.length > 240 ||
        typeof ordinal !== "number" || !Number.isSafeInteger(ordinal) || ordinal < 1 || ordinal > 512 || ordinals.has(ordinal) ||
        (inverse !== "create" && inverse !== "replace" && inverse !== "delete") ||
        typeof status !== "string" || !recoveryBatchStepStates.has(status) ||
        !hash(current_sha256) || !hash(restored_sha256) ||
        (inverse === "create") !== (current_sha256 === null) ||
        (inverse === "delete") !== (restored_sha256 === null)) throw new Error("Invalid batch step");
    ids.add(id);
    ordinals.add(ordinal);
    return { id, relative, ordinal, inverse, status, current_sha256, restored_sha256 };
  });
  return { status, steps: parsed };
}
function parseRecoveryBatchReview(value: unknown, groupId: string): RecoveryBatchReview {
  if (typeof value !== "object" || value === null) throw new Error("Invalid batch review");
  const { plan, fingerprint } = value as Record<string, unknown>;
  if (typeof fingerprint !== "string" || !/^[0-9a-f]{64}$/.test(fingerprint) ||
      typeof plan !== "object" || plan === null) throw new Error("Invalid batch review");
  const { group_id, proposed } = plan as Record<string, unknown>;
  const parsed = parseRecoveryBatchOutcome(plan);
  if (group_id !== groupId || typeof proposed !== "number" || !Number.isSafeInteger(proposed) ||
      proposed < 0 || proposed > 512 || parsed.steps.some(step => step.ordinal > proposed) ||
      (parsed.status === "ready_for_recheck" &&
        (parsed.steps.length !== proposed || !parsed.steps.some(step => step.status === "replacement_present") ||
          parsed.steps.some(step => step.status !== "replacement_present" && step.status !== "already_restored")))) {
    throw new Error("Invalid batch review");
  }
  return { groupId, fingerprint, ...parsed };
}
function recoveryBatchMessage(status: string, spanish: boolean): string {
  const messages: Record<string, [string, string]> = {
    ready_for_recheck: ["Plan verificado. Requiere nueva comprobación y confirmación nativa.", "Plan verified. Recheck and native confirmation required."],
    already_restored: ["Ya restaurado y verificado.", "Already restored and verified."],
    replacement_present: ["Pendiente de restaurar.", "Pending restoration."],
    original_intact: ["Estado original presente, sin prueba de reversión.", "Original state present, reversal not proven."],
    incomplete_group: ["Faltan registros del lote.", "Batch records are missing."],
    incomplete_inventory: ["Inventario incompleto o ilegible.", "Inventory incomplete or unreadable."],
    ambiguous_group: ["Lote ambiguo o duplicado.", "Ambiguous or duplicate batch."],
    needs_review: ["Conflicto: requiere revisión manual.", "Conflict: manual review required."],
    project_mismatch: ["Proyecto incorrecto.", "Wrong project."],
    unavailable: ["No disponible.", "Unavailable."],
    plan_changed: ["El plan ha cambiado. Comprueba el lote otra vez.", "Plan changed. Check the batch again."],
    capacity_unavailable: ["No hay capacidad suficiente para los registros inversos.", "Insufficient capacity for inverse records."],
    cancelled: ["Operación cancelada.", "Operation cancelled."],
    restored: ["Restaurado.", "Restored."],
    partial: ["Restauración parcial. Comprueba el lote antes de reanudar.", "Partial restoration. Check the batch before resuming."],
    stopped: ["Restauración detenida. Revisa los registros.", "Restoration stopped. Review records."],
    not_attempted: ["No ejecutado.", "Not attempted."],
    unverified_failure: ["Fallo no verificado. Requiere revisión.", "Unverified failure. Review required."],
  };
  return messages[status]?.[spanish ? 0 : 1] ?? status;
}

type RecoveryFileState = "original_intact" | "replacement_present" | "needs_review" | "project_mismatch" | "unavailable" | "restored" | "cancelled" | "discarded" | "exported";

function recoveryFileMessage(state: RecoveryFileState, spanish: boolean): string {
  switch (state) {
    case "original_intact": return spanish ? "El estado original coincide con el registro." : "The original state matches the record.";
    case "replacement_present": return spanish ? "El estado actual coincide con el cambio registrado." : "The current state matches the recorded change.";
    case "needs_review": return spanish ? "No se puede verificar la identidad, los datos o los metadatos. No se realizará una restauración directa." : "Identity, contents or metadata could not be verified. Direct recovery is blocked.";
    case "project_mismatch": return spanish ? "La carpeta seleccionada no corresponde al proyecto del registro." : "The selected folder does not match the recorded project.";
    case "unavailable": return spanish ? "No se puede leer o verificar el archivo actual." : "The current file cannot be read or verified.";
    case "restored": return spanish ? "Cambio deshecho. Se conserva un nuevo registro cifrado." : "Change undone. A new encrypted recovery record is retained.";
    case "cancelled": return spanish ? "Operación cancelada." : "Operation cancelled.";
    case "discarded": return spanish ? "Copia de recuperación eliminada." : "Recovery backup deleted.";
    case "exported": return spanish ? "Copia original exportada sin cifrar. El proyecto y el registro cifrado se conservan." : "Original copy exported unencrypted. Project and encrypted record retained.";
  }
}

function RecoveryReview({ spanish, onClose }: { spanish: boolean; onClose: () => void }) {
  const [listing, setListing] = useState<ReturnType<typeof parseRecoveryListing> | null>(null);
  const [failed, setFailed] = useState(false);
  const [loading, setLoading] = useState(true);
  const [refresh, setRefresh] = useState(0);
  const [checking, setChecking] = useState<string | null>(null);
  const [action, setAction] = useState<"inspect" | "restore" | "discard" | "export">("inspect");
  const [results, setResults] = useState<Record<string, RecoveryFileState | "error">>({});
  const checkingRef = useRef(false);
  const [notice, setNotice] = useState<"restored" | "discarded" | null>(null);
  const [batchReview, setBatchReview] = useState<RecoveryBatchReview | null>(null);
  const [batchOutcome, setBatchOutcome] = useState<RecoveryBatchOutcome | null>(null);
  const [batchError, setBatchError] = useState(false);
  const [batchBusy, setBatchBusy] = useState<"inspect" | "restore" | null>(null);
  const groupIds = [...new Set(listing?.entries.flatMap(entry => entry.group ? [entry.group.id] : []) ?? [])];

  const reviewBatch = async (groupId: string) => {
    if (checkingRef.current || loading) return;
    checkingRef.current = true;
    setBatchBusy("inspect");
    setBatchReview(null);
    setBatchOutcome(null);
    setBatchError(false);
    try {
      const result = await invoke<unknown>("inspect_appcontainer_recovery_batch", { groupId });
      if (result !== null) setBatchReview(parseRecoveryBatchReview(result, groupId));
    } catch { setBatchError(true); }
    finally { checkingRef.current = false; setBatchBusy(null); }
  };

  const restoreBatch = async () => {
    if (checkingRef.current || loading || batchReview?.status !== "ready_for_recheck") return;
    const { groupId, fingerprint } = batchReview;
    checkingRef.current = true;
    setBatchBusy("restore");
    setBatchError(false);
    setBatchOutcome(null);
    // Always consume the visual review; even cancellation requires a new check.
    setBatchReview(null);
    try {
      const result = await invoke<unknown>("restore_appcontainer_recovery_batch", { groupId, fingerprint });
      if (result !== null) setBatchOutcome(parseRecoveryBatchOutcome(result));
    } catch { setBatchError(true); }
    finally {
      checkingRef.current = false;
      setBatchBusy(null);
      setLoading(true);
      setRefresh(n => n + 1);
    }
  };

  const inspectRecord = async (id: string, operation: "inspect" | "restore" | "discard" | "export" = "inspect") => {
    if (checkingRef.current) return;
    checkingRef.current = true;
    setChecking(id);
    setBatchReview(null);
    setBatchOutcome(null);
    setBatchError(false);
    setAction(operation);
    setNotice(null);
    setResults((old) => {
      const next = { ...old };
      delete next[id];
      return next;
    });
    try {
      const command = operation === "restore" ? "restore_appcontainer_recovery"
        : operation === "discard" ? "discard_appcontainer_recovery"
        : operation === "export" ? "export_appcontainer_recovery" : "inspect_appcontainer_recovery";
      const result = await invoke<unknown>(command, { id });
      if (result === null) return;
      if (result !== "original_intact" && result !== "replacement_present" &&
          result !== "needs_review" && result !== "project_mismatch" && result !== "unavailable" &&
          !(operation === "restore" && result === "restored") &&
          !(operation === "discard" && result === "discarded") &&
          !(operation === "export" && result === "exported") &&
          !(operation !== "inspect" && result === "cancelled")) {
        throw new Error("Invalid recovery state");
      }
      setResults((old) => ({ ...old, [id]: result }));
      if (result === "discarded" || result === "restored") {
        // A restore adds an inverse record. Read authoritative counts and
        // permissions again instead of guessing changes locally.
        setNotice(result);
        setLoading(true);
        setRefresh((n) => n + 1);
      }
    } catch {
      setResults((old) => ({ ...old, [id]: "error" }));
    } finally {
      checkingRef.current = false;
      setChecking(null);
      setAction("inspect");
    }
  };

  useEffect(() => {
    let active = true;
    setLoading(true);
    setFailed(false);
    setListing(null);
    setResults({});
    void invoke<unknown>("list_appcontainer_recovery_records")
      .then(parseRecoveryListing)
      .then((result) => { if (active) setListing(result); })
      .catch(() => { if (active) setFailed(true); })
      .finally(() => { if (active) setLoading(false); });
    return () => { active = false; };
  }, [refresh]);

  return (
    <ModalBackdrop label={spanish ? "Registros de recuperación" : "Recovery records"} onClose={checking || batchBusy ? undefined : onClose}>
      <div className="modal-card" style={{ maxWidth: 720, width: "min(720px, 94vw)" }}>
        <div className="modal-header">
          <strong>{spanish ? "Revisión de recuperación" : "Recovery review"}</strong>
        </div>
        <div className="modal-body" style={{ maxHeight: "60vh", overflowY: "auto" }}>
          <p>{spanish
            ? "Selecciona el proyecto original para comprobar un cambio. Puedes deshacer creaciones, modificaciones y eliminaciones verificadas con confirmación nativa. Los conflictos no se sobrescriben; si existe una copia original, puedes exportarla."
            : "Select the original project to verify a change. Verified creations, replacements and deletions can be undone with native confirmation. Conflicts are not overwritten; original copies can be exported when available."}</p>
          {loading && <p role="status">{spanish ? "Comprobando registros…" : "Checking records…"}</p>}
          {failed && <p role="alert">{spanish ? "No se pudieron leer los registros." : "Could not read recovery records."}</p>}
          {notice && <p role="status">{recoveryFileMessage(notice, spanish)}</p>}
          {listing && <p>{spanish
            ? `${listing.inventory.valid + listing.inventory.unreadable} de 1024 registros · ${(listing.inventory.stored_bytes / 1048576).toFixed(2)} MiB de 128 MiB · ${listing.inventory.unbound} sin identidad verificada`
            : `${listing.inventory.valid + listing.inventory.unreadable} of 1024 records · ${(listing.inventory.stored_bytes / 1048576).toFixed(2)} MiB of 128 MiB · ${listing.inventory.unbound} without verified identity`}</p>}
          {listing?.entries.some(entry => entry.group !== null) && <p>{spanish
            ? "Los registros agrupados pertenecen a una misma revisión del agente. Pueden faltar propuestas rechazadas, fallidas o registros descartados. Comprueba cada archivo antes de deshacerlo."
            : "Grouped records belong to the same agent review. Rejected or failed proposals and discarded records may be missing. Verify each file before undoing it."}</p>}
          {groupIds.length > 0 && (
            <section aria-label={spanish ? "Restauración de lotes" : "Batch restoration"} style={{ display: "grid", gap: 8, marginBlock: 12 }}>
              <strong>{spanish ? "Restaurar o reanudar un lote" : "Restore or resume a batch"}</strong>
              <p>{spanish
                ? "Se verificará todo el lote. Las operaciones no son atómicas: un fallo puede dejar una restauración parcial."
                : "The entire batch will be checked. Operations are not atomic: a failure may leave a partial restoration."}</p>
              {groupIds.map(groupId => (
                <button key={groupId} type="button" className="btn-secondary" style={{ overflowWrap: "anywhere" }}
                  disabled={loading || checking !== null || batchBusy !== null} onClick={() => void reviewBatch(groupId)}>
                  {spanish ? "Comprobar lote" : "Check batch"} · {groupId}
                </button>
              ))}
            </section>
          )}
          {batchBusy && <p role="status">{batchBusy === "inspect"
            ? (spanish ? "Comprobando lote…" : "Checking batch…")
            : (spanish ? "Confirmación y restauración en curso…" : "Confirmation and restoration in progress…")}</p>}
          {batchError && <p role="alert">{spanish
            ? "No se pudo verificar el resultado del lote. Actualiza los registros antes de volver a intentarlo."
            : "Could not verify the batch outcome. Refresh records before retrying."}</p>}
          {(batchReview || batchOutcome) && (
            <section style={{ border: "1px solid var(--border-strong)", padding: 12, borderRadius: 6, overflowWrap: "anywhere" }}>
              <strong>{batchReview ? (spanish ? "Plan de reversión" : "Reversal plan") : (spanish ? "Resultado del lote" : "Batch result")}</strong>
              <p role="status">{recoveryBatchMessage((batchReview ?? batchOutcome)!.status, spanish)}</p>
              <ol style={{ paddingInlineStart: 20 }}>
                {(batchReview ?? batchOutcome)!.steps.map(step => (
                  <li key={step.id} style={{ marginBlock: 8 }}>
                    <strong>{step.relative}</strong>
                    <div>{step.inverse === "create" ? (spanish ? "Recuperar archivo" : "Recreate file")
                      : step.inverse === "delete" ? (spanish ? "Deshacer creación" : "Undo creation")
                      : (spanish ? "Restaurar contenido" : "Restore contents")} · {recoveryBatchMessage(step.status, spanish)}</div>
                    {batchReview && <details>
                      <summary>SHA-256</summary>
                      <div>{spanish ? "Actual" : "Current"}: <code>{step.current_sha256 ?? (spanish ? "Ausente" : "Absent")}</code></div>
                      <div>{spanish ? "Resultado" : "Result"}: <code>{step.restored_sha256 ?? (spanish ? "Ausente" : "Absent")}</code></div>
                    </details>}
                  </li>
                ))}
              </ol>
              {batchReview?.status === "ready_for_recheck" && (
                <button type="button" className="btn-primary" disabled={loading || checking !== null || batchBusy !== null}
                  onClick={() => void restoreBatch()}>
                  {batchReview.steps.some(step => step.status === "already_restored")
                    ? (spanish ? "Reanudar con confirmación" : "Resume with confirmation")
                    : (spanish ? "Restaurar lote con confirmación" : "Restore batch with confirmation")}
                </button>
              )}
            </section>
          )}
          {listing?.inventory.capacity_reached && <p role="alert">{spanish ? "Almacenamiento de recuperación lleno. Revisa los registros antes de aplicar cambios." : "Recovery storage is full. Review records before applying changes."}</p>}
          {listing?.inventory.incomplete && <p role="alert">{spanish ? "Listado incompleto. Pueden existir más registros." : "Incomplete listing. More records may exist."}</p>}
          {listing && listing.entries.length === 0 && !listing.inventory.incomplete && (
            <p>{spanish ? "No hay registros." : "No recovery records found."}</p>
          )}
          {listing && listing.entries.length > 0 && (
            <ul style={{ listStyle: "none", padding: 0, display: "grid", gap: 8 }}>
              {listing.entries.map((entry) => (
                <li key={entry.id} style={{ border: "1px solid var(--border-strong)", borderRadius: 6, padding: 10, overflowWrap: "anywhere" }}>
                  <strong>{entry.relative ?? (spanish ? "Registro ilegible" : "Unreadable record")}</strong>
                  <div style={{ color: "var(--muted)", fontSize: 12 }}>{entry.id}</div>
                  {entry.group && <div style={{ color: "var(--muted)", fontSize: 12 }}>
                    {spanish ? "Lote" : "Batch"}: <code>{entry.group.id}</code>
                    {" · "}{spanish ? "Decisión" : "Decision"} {entry.group.ordinal}/{entry.group.proposed}
                    {!entry.identity_bound && (spanish ? " · Registro provisional o antiguo" : " · Pending or legacy record")}
                  </div>}
                  <div>{entry.status === "unverified"
                    ? (entry.operation === "create" ? (spanish ? "Creación" : "Creation")
                      : entry.operation === "delete" ? (spanish ? "Eliminación" : "Deletion")
                      : (spanish ? "Modificación" : "Replacement")) + " · " +
                      (entry.identity_bound ? (spanish ? "Pendiente de comprobar" : "Not checked")
                        : (spanish ? "Sin identidad verificable" : "No verified identity"))
                    : (spanish ? "No se puede validar o leer" : "Cannot validate or read")}</div>
                  {entry.status === "unverified" && (
                    <button type="button" className="btn-secondary" style={{ marginTop: 8 }} disabled={checking !== null || loading || batchBusy !== null}
                      onClick={() => void inspectRecord(entry.id)}>
                      {checking === entry.id && action === "inspect"
                        ? (spanish ? "Comprobando…" : "Checking…")
                        : (spanish ? "Comprobar archivo" : "Check file")}
                    </button>
                  )}
                  {entry.identity_bound && (results[entry.id] === "replacement_present" || (checking === entry.id && action === "restore")) && (
                    <button type="button" className="btn-secondary" style={{ marginTop: 8, marginInlineStart: 8 }}
                      disabled={checking !== null || loading || batchBusy !== null} onClick={() => void inspectRecord(entry.id, "restore")}>
                      {checking === entry.id && action === "restore"
                        ? (spanish ? "Restaurando…" : "Restoring…")
                        : entry.operation === "create" ? (spanish ? "Deshacer creación" : "Undo creation")
                        : entry.operation === "delete" ? (spanish ? "Recuperar archivo" : "Recover deleted file")
                        : (spanish ? "Restaurar original" : "Restore original")}
                    </button>
                  )}
                  {entry.status === "unverified" && (
                    (entry.operation === "create" && !entry.identity_bound) ||
                    (entry.identity_bound && (results[entry.id] === "original_intact" ||
                      (entry.operation !== "delete" && results[entry.id] === "replacement_present"))) ||
                    (entry.operation === "replace" && results[entry.id] === "original_intact") ||
                    (checking === entry.id && action === "discard")) && (
                    <button type="button" className="btn-secondary" style={{ marginTop: 8, marginInlineStart: 8 }}
                      disabled={checking !== null || loading || batchBusy !== null} onClick={() => void inspectRecord(entry.id, "discard")}>
                      {checking === entry.id && action === "discard"
                        ? (spanish ? "Eliminando…" : "Deleting…")
                        : (spanish ? "Eliminar copia" : "Delete backup")}
                    </button>
                  )}
                  {entry.status === "unverified" && entry.has_original && (
                    <button type="button" className="btn-secondary" style={{ marginTop: 8, marginInlineStart: 8 }}
                      disabled={checking !== null || loading || batchBusy !== null} onClick={() => void inspectRecord(entry.id, "export")}>
                      {checking === entry.id && action === "export"
                        ? (spanish ? "Exportando…" : "Exporting…")
                        : (spanish ? "Exportar copia original" : "Export original copy")}
                    </button>
                  )}
                  {results[entry.id] && (
                    <p role="status">{results[entry.id] === "error"
                      ? (spanish ? "No se pudo completar la operación. Los registros se conservan." : "The operation could not be completed. Records are retained.")
                      : recoveryFileMessage(results[entry.id] as RecoveryFileState, spanish)}</p>
                  )}
                </li>
              ))}
            </ul>
          )}
        </div>
        <div className="modal-footer">
          <button type="button" className="btn-secondary" disabled={loading || checking !== null || batchBusy !== null} onClick={() => { setBatchReview(null); setBatchOutcome(null); setBatchError(false); setRefresh((n) => n + 1); }}>
            {spanish ? "Actualizar" : "Refresh"}
          </button>
          <button type="button" className="btn-primary" disabled={checking !== null || batchBusy !== null} onClick={onClose}>{spanish ? "Cerrar" : "Close"}</button>
        </div>
      </div>
    </ModalBackdrop>
  );
}

export function RecoveryNotice({ spanish }: { spanish: boolean }) {
  const [inventory, setInventory] = useState<RecoveryInventory | null>(null);
  const [failed, setFailed] = useState(false);
  const [loading, setLoading] = useState(false);
  const [refresh, setRefresh] = useState(0);
  const [reviewOpen, setReviewOpen] = useState(false);

  useEffect(() => {
    // The headless/web bridge must never invoke this desktop-only command.
    if (!isTauriDesktop()) return;
    let active = true;
    setLoading(true);
    void invoke<unknown>("get_appcontainer_recovery_inventory")
      .then(parseRecoveryInventory)
      .then((result) => {
        if (!active) return;
        setInventory(result);
        setFailed(false);
      })
      .catch(() => {
        if (active) setFailed(true);
      })
      .finally(() => {
        if (active) setLoading(false);
      });
    return () => { active = false; };
  }, [refresh]);

  if (!failed && (!inventory || (!inventory.valid && !inventory.unreadable && !inventory.incomplete))) {
    return null;
  }

  return (
    <section className="appcontainer-recovery-notice" aria-label={spanish ? "Recuperación de archivos" : "File recovery"}>
      <AlertTriangle size={16} aria-hidden="true" />
      <div className="appcontainer-recovery-copy" role="status" aria-live="polite">
        <strong>{spanish ? "Registros de recuperación de archivos" : "File recovery records"}</strong>
        {inventory && (
          <span>
            {spanish
              ? `${inventory.valid} válidos · ${inventory.unreadable} ilegibles`
              : `${inventory.valid} valid · ${inventory.unreadable} unreadable`}
          </span>
        )}
        {inventory?.capacity_reached && <span>{spanish ? "Almacenamiento de recuperación lleno." : "Recovery storage is full."}</span>}
        {(failed || inventory?.incomplete) && (
          <span>{spanish ? "La comprobación no se ha completado." : "The scan could not be completed."}</span>
        )}
        <span>
          {spanish
            ? "Los registros se conservan hasta que puedan revisarse."
            : "Records are retained until they can be reviewed."}
        </span>
      </div>
      <button type="button" className="btn-secondary" disabled={loading} onClick={() => setRefresh((n) => n + 1)}>
        <RefreshCw size={14} aria-hidden="true" />
        {loading ? (spanish ? "Comprobando…" : "Checking…") : (spanish ? "Volver a comprobar" : "Check again")}
      </button>
      <button type="button" className="btn-secondary" onClick={() => setReviewOpen(true)}>
        {spanish ? "Revisar registros" : "Review records"}
      </button>
      {reviewOpen && <RecoveryReview spanish={spanish} onClose={() => {
        setReviewOpen(false);
        setRefresh((n) => n + 1);
      }} />}
    </section>
  );
}
