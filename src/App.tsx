import { PanelResizer } from "./components/PanelResizer";
import { lazy, Suspense, useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  Background,
  MiniMap,
  MarkerType,
  Panel,
  ReactFlow,
  ReactFlowProvider,
  useNodesInitialized,
  useReactFlow,
  type Viewport,
  type NodeTypes,
} from "@xyflow/react";
import "@xyflow/react/dist/style.css";
import { checkHeadlessHealth, invoke, isTauriDesktop, listen } from "./lib/bridge";
import { WebAuthGate } from "./components/WebAuthGate";
import { useTheme } from "./lib/theme";
import { getHarnessReadiness } from "./lib/harnessReadiness";
import { NewHarnessLauncher } from "./components/NewHarnessLauncher";
import {
  AlertTriangle,
  CircleAlert,
  Boxes,
  Inbox,
  Check,
  Crosshair,
  Eye,
  EyeOff,
  FolderOpen,
  LayoutGrid,
  Maximize,
  Maximize2,
  Minimize2,
  MessageSquare,
  Minus,
  PanelLeftClose,
  PanelLeftOpen,
  PanelRightClose,
  PanelRightOpen,
  Play,
  Plus,
  RefreshCw,
  Save,
  Settings,
  Sliders,
  Sparkles,
  Square,
  Workflow,
  X,
} from "lucide-react";
import { arePortsCompatible } from "./components/nodePorts";
import { LoorsNode } from "./components/nodes/LoorsNode";
import { Sidebar } from "./components/Sidebar";
import { ConsolePanel } from "./components/ConsolePanel";
import { ModalBackdrop } from "./components/ModalBackdrop";
import { HumanGateModal } from "./components/HumanGateModal";
import type { SettingsTab } from "./components/SettingsModal";
import { type UpdateCheckResult } from "./components/UpdateModal";
import { DownloadsDock } from "./components/DownloadsDock";
import { useGraphStore } from "./store/useGraphStore";
import { useI18n } from "./i18n";
import {
  isResourceKind,
  NODE_BLUEPRINTS,
  parseCloudModelPath,
  parseGgufMetadata,
  parseWorkflowJson,
  remoteCloudModelsInNodes,
  validateGraphBeforeRun,
  workflowRevision,
  type EngineEvent,
  type LoorsNodeKind,
  type ModelLoadProgressEvent,
  type RuntimeStatusSnapshot,
} from "./types/graph";

const Inspector = lazy(() => import("./components/Inspector").then((module) => ({ default: module.Inspector })));
const OperatorInbox = lazy(() => import("./components/OperatorInbox").then((module) => ({ default: module.OperatorInbox })));
const WorkflowIoModal = lazy(() => import("./components/WorkflowIoModal").then((module) => ({ default: module.WorkflowIoModal })));
const SettingsModal = lazy(() => import("./components/SettingsModal").then((module) => ({ default: module.SettingsModal })));
const ModelTuningModal = lazy(() => import("./components/ModelTuningModal").then((module) => ({ default: module.ModelTuningModal })));
const ArchitectChat = lazy(() => import("./components/ArchitectChat").then((module) => ({ default: module.ArchitectChat })));
const AgentWorkspaceView = lazy(() => import("./components/AgentWorkspaceView").then((module) => ({ default: module.AgentWorkspaceView })));

const nodeTypes: NodeTypes = {
  loorsNode: LoorsNode,
  loopyNode: LoorsNode,
};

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

function RecoveryNotice({ spanish }: { spanish: boolean }) {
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

function LoorsStudioInner() {
  const { locale, t } = useI18n();
  const { resolved: resolvedTheme } = useTheme();
  const { screenToFlowPosition, fitView, setViewport, zoomIn, zoomOut, getNodes, getNodesBounds } = useReactFlow();
  const nodesInitialized = useNodesInitialized();
  const canvasRef = useRef<HTMLElement>(null);
  const harnessViewports = useRef(new Map<string, Viewport>());
  const fitReadable = useCallback((width: number, height: number) => {
    const graphNodes = getNodes();
    if (!graphNodes.length) return;
    const bounds = getNodesBounds(graphNodes);
    const pad = 56;
    const fitZoom = Math.min((width - pad * 2) / bounds.width, (height - pad * 2) / bounds.height);
    const zoom = Math.min(1, Math.max(0.85, fitZoom));
    const x = bounds.width * zoom <= width - pad * 2
      ? (width - bounds.width * zoom) / 2 - bounds.x * zoom
      : pad - bounds.x * zoom;
    const y = bounds.height * zoom <= height - pad * 2
      ? (height - bounds.height * zoom) / 2 - bounds.y * zoom
      : pad - bounds.y * zoom;
    void setViewport({ x, y, zoom });
  }, [getNodes, getNodesBounds, setViewport]);
  const appMode = useGraphStore((s) => s.appMode);
  const draftPersistenceError = useGraphStore((s) => s.draftPersistenceError);
  const setAppMode = useGraphStore((s) => s.setAppMode);
  const rightPanelTab = useGraphStore((s) => s.rightPanelTab);
  const setRightPanelTab = useGraphStore((s) => s.setRightPanelTab);
  const dimResourceEdges = useGraphStore((s) => s.dimResourceEdges);
  const setDimResourceEdges = useGraphStore((s) => s.setDimResourceEdges);
  const selectedNodeId = useGraphStore((s) => s.selectedNodeId);
  const agentRunning = useGraphStore((s) => s.agentRunning);
  const agentActiveTitle = useGraphStore((s) => s.agentActiveTitle);

  const workflowName = useGraphStore((s) => s.workflowName);
  const setWorkflowName = useGraphStore((s) => s.setWorkflowName);
  const nodes = useGraphStore((s) => s.nodes);
  const edges = useGraphStore((s) => s.edges);
  const onNodesChange = useGraphStore((s) => s.onNodesChange);
  const onEdgesChange = useGraphStore((s) => s.onEdgesChange);
  const onConnect = useGraphStore((s) => s.onConnect);
  const addNode = useGraphStore((s) => s.addNode);
  const autoLayout = useGraphStore((s) => s.autoLayout);
  const harnessTabs = useGraphStore((s) => s.harnessTabs);
  const activeHarnessTabId = useGraphStore((s) => s.activeHarnessTabId);
  const createHarnessTab = useGraphStore((s) => s.createHarnessTab);
  const loadTemplate = useGraphStore((s) => s.loadTemplate);
  const setArchitectSeedPrompt = useGraphStore((s) => s.setArchitectSeedPrompt);
  const [launcherOpen, setLauncherOpen] = useState(false);
  const [studioWelcome, setStudioWelcome] = useState(false);
  useEffect(() => {
    if (appMode !== "harness" || localStorage.getItem("loors_studio_visited")) return;
    localStorage.setItem("loors_studio_visited", "1");
    const studio = useGraphStore.getState();
    if (!studio.dirty && !studio.savedLibraryName && studio.runStatus === "idle") {
      setStudioWelcome(true);
      setLauncherOpen(true);
    }
  }, [appMode]);
  const switchHarnessTab = useGraphStore((s) => s.switchHarnessTab);
  const closeHarnessTab = useGraphStore((s) => s.closeHarnessTab);
  const savedLibraryName = useGraphStore((s) => s.savedLibraryName);
  const dirty = useGraphStore((s) => s.dirty);
  const autoSaveHarnesses = useGraphStore((s) => s.autoSaveHarnesses);
  const pendingGate = useGraphStore((s) => s.pendingGate);
  const setSelectedNodeId = useGraphStore((s) => s.setSelectedNodeId);
  const exportWorkflow = useGraphStore((s) => s.exportWorkflow);
  const importWorkflow = useGraphStore((s) => s.importWorkflow);
  const selectedBackend = useGraphStore((s) => s.selectedBackend);
  const runStatus = useGraphStore((s) => s.runStatus);
  const loadedModelName = useGraphStore((s) => s.loadedModelName);
  const loadedContextSize = useGraphStore((s) => s.loadedContextSize);
  const modelLoadProgress = useGraphStore((s) => s.modelLoadProgress);
  const setModelLoadProgress = useGraphStore((s) => s.setModelLoadProgress);
  const upsertModelDownload = useGraphStore((s) => s.upsertModelDownload);
  const prepareRun = useGraphStore((s) => s.prepareRun);
  const applyEngineEvent = useGraphStore((s) => s.applyEngineEvent);
  const updateNodeConfig = useGraphStore((s) => s.updateNodeConfig);
  const consoleOpen = useGraphStore((s) => s.consoleOpen);
  const setConsoleOpen = useGraphStore((s) => s.setConsoleOpen);

  const [settingsOpen, setSettingsOpen] = useState(false);
  const [inboxOpen, setInboxOpen] = useState(false);
  const [settingsTab, setSettingsTab] = useState<SettingsTab>("general");
  const [updateInfo, setUpdateInfo] = useState<UpdateCheckResult | null>(null);
  const [ioOpen, setIoOpen] = useState(false);
  const [webAuthRequired, setWebAuthRequired] = useState(false);

  useEffect(() => {
    void checkHeadlessHealth().then((res) => {
      if (res.isHeadlessServer && res.authRequired && !res.authenticated) {
        setWebAuthRequired(true);
      }
    });
    const onAuthRequired = () => setWebAuthRequired(true);
    window.addEventListener("loors:auth-required", onAuthRequired);
    return () => window.removeEventListener("loors:auth-required", onAuthRequired);
  }, []);
  const leftPanelOpen = useGraphStore((s) => s.leftPanelOpen);
  const setLeftPanelOpen = useGraphStore((s) => s.setLeftPanelOpen);
  const rightPanelOpen = useGraphStore((s) => s.rightPanelOpen);
  const setRightPanelOpen = useGraphStore((s) => s.setRightPanelOpen);
  const sidebarCollapsed = !leftPanelOpen;
  const rightPanelCollapsed = !rightPanelOpen;
  const [wideInspector, setWideInspector] = useState(false);
  const inspectorExpanded = wideInspector && rightPanelOpen && rightPanelTab === "inspector";
  const paletteHidden = sidebarCollapsed || inspectorExpanded;
  const [harnessLeftWidth, setHarnessLeftWidth] = useState<number>(() => {
    const saved = Number(localStorage.getItem("loors_harness_left_w"));
    return Number.isFinite(saved) && saved >= 190 && saved <= 440 ? saved : 256;
  });
  const [harnessRightWidth, setHarnessRightWidth] = useState<number>(() => {
    const saved = Number(localStorage.getItem("loors_harness_right_w"));
    return Number.isFinite(saved) && saved >= 280 && saved <= 640 ? saved : 360;
  });

  const [banner, setBannerText] = useState<string | null>(null);
  // Notices are transient: each call restarts the timer, even for a repeated
  // message, and hovering the toast keeps it on screen.
  const [bannerSeq, setBannerSeq] = useState(0);
  const [bannerHovered, setBannerHovered] = useState(false);
  const setBanner = useCallback((text: string | null) => {
    setBannerText(text);
    setBannerSeq((n) => n + 1);
  }, []);
  useEffect(() => {
    if (!banner || bannerHovered) return;
    const ms = Math.min(9000, 3500 + banner.length * 40);
    const timer = window.setTimeout(() => setBannerText(null), ms);
    return () => window.clearTimeout(timer);
  }, [banner, bannerSeq, bannerHovered]);
  const [renamingHarness, setRenamingHarness] = useState(false);
  const [harnessNotice, setHarnessNotice] = useState<{ tabId: string; text: string } | null>(null);
  const [canvasZoom, setCanvasZoom] = useState(1);
  const [inspectorEdgeId, setInspectorEdgeId] = useState<string | null>(null);
  const [pendingHarnessClose, setPendingHarnessClose] = useState<string | null>(null);
  const [closeError, setCloseError] = useState<string | null>(null);
  const [closingHarnessId, setClosingHarnessId] = useState<string | null>(null);
  const closeInProgress = useRef(false);
  const saveQueue = useRef(Promise.resolve());
  const [runtimeSnap, setRuntimeSnap] = useState<RuntimeStatusSnapshot | null>(null);
  const [triggerArmed, setTriggerArmed] = useState(false);
  const [quickAdd, setQuickAdd] = useState<{
    screenX: number;
    screenY: number;
    flowPos: { x: number; y: number };
    query: string;
    /** When set, the picked node is added after this node and connected to it. */
    fromNodeId?: string;
  } | null>(null);
  const addNodeConnected = useGraphStore((s) => s.addNodeConnected);

  // "+" button on a node: open the quick-add menu next to it.
  useEffect(() => {
    const onQuickAddAfter = (event: Event) => {
      const { nodeId, x, y } = (event as CustomEvent<{ nodeId: string; x: number; y: number }>).detail;
      setQuickAdd({ screenX: x, screenY: y, flowPos: screenToFlowPosition({ x, y }), query: "", fromNodeId: nodeId });
    };
    window.addEventListener("loors:quick-add-after", onQuickAddAfter);
    return () => window.removeEventListener("loors:quick-add-after", onQuickAddAfter);
  }, [screenToFlowPosition]);

  useEffect(() => {
    invoke<RuntimeStatusSnapshot>("get_runtime_status")
      .then(setRuntimeSnap)
      .catch(() => {});
    invoke<{
      webhook_running: boolean;
      interval_running: boolean;
      telegram_running?: boolean;
      services?: Array<{ running: boolean }>;
    }>("get_trigger_status")
      .then((st) =>
        setTriggerArmed(
          Boolean(st.services?.some((service) => service.running) ||
            st.webhook_running || st.interval_running || st.telegram_running)
        )
      )
      .catch(() => {});
  }, [settingsOpen, selectedBackend]);

  const activeRuntimeInfo = useMemo(() => {
    const installed = runtimeSnap?.installed ?? [];
    if (installed.length === 0) return null;
    if (selectedBackend !== "auto") {
      return (
        installed.find((rt) => rt.backend === selectedBackend) ?? installed[0]
      );
    }
    return (
      installed.find((rt) => rt.backend === "cuda") ??
      installed.find((rt) => rt.backend === "vulkan") ??
      installed.find((rt) => rt.backend === "metal") ??
      installed[0]
    );
  }, [runtimeSnap, selectedBackend]);

  const activeRuntimeLabel = activeRuntimeInfo
    ? `llama.cpp ${activeRuntimeInfo.backend}`
    : `llama.cpp ${selectedBackend}`;

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (document.querySelector("dialog.loors-dialog[open]")) return;
      if ((e.ctrlKey || e.metaKey) && e.key === "1") {
        e.preventDefault();
        setAppMode("agent");
      } else if ((e.ctrlKey || e.metaKey) && e.key === "2") {
        e.preventDefault();
        setAppMode("harness");
      } else if ((e.ctrlKey || e.metaKey) && e.shiftKey && (e.key === "b" || e.key === "B")) {
        e.preventDefault();
        setRightPanelOpen(!rightPanelOpen);
      } else if ((e.ctrlKey || e.metaKey) && (e.key === "b" || e.key === "B")) {
        e.preventDefault();
        setLeftPanelOpen(!leftPanelOpen);
      } else if ((e.ctrlKey || e.metaKey) && (e.key === "j" || e.key === "J")) {
        if (appMode === "harness") {
          e.preventDefault();
          setConsoleOpen(!consoleOpen);
        }
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [appMode, consoleOpen, leftPanelOpen, rightPanelOpen, setAppMode, setConsoleOpen, setLeftPanelOpen, setRightPanelOpen]);

  useEffect(() => {
    const onOpenModels = (ev: Event) => {
      const detail = (ev as CustomEvent<{ tab?: "local" | "discover" | "cloud" }>).detail;
      setSettingsTab(detail?.tab === "cloud" ? "cloud" : "models");
      setSettingsOpen(true);
    };
    const onOpenRuntime = () => {
      setSettingsTab("runtime");
      setSettingsOpen(true);
    };
    const onRunWorkflow = (ev: Event) => {
      const detail = (ev as CustomEvent<{ startNodeId?: string }>).detail;
      void handleRun(detail?.startNodeId);
    };
    window.addEventListener("loors:open-models-modal", onOpenModels);
    window.addEventListener("loors:open-runtime-modal", onOpenRuntime);
    window.addEventListener("loors:run-workflow", onRunWorkflow);
    return () => {
      window.removeEventListener("loors:open-models-modal", onOpenModels);
      window.removeEventListener("loors:open-runtime-modal", onOpenRuntime);
      window.removeEventListener("loors:run-workflow", onRunWorkflow);
    };
  });

  // Silent background check for app updates on startup
  useEffect(() => {
    invoke<UpdateCheckResult>("check_app_update", { repo: null })
      .then((res) => {
        if (res.updateAvailable) {
          setUpdateInfo(res);
        }
      })
      .catch(() => {});
  }, []);

  useEffect(() => {
    let cancelled = false;
    let unlisten: (() => void) | undefined;
    invoke<import("./types/graph").ModelDownloadEvent[]>("list_active_model_downloads")
      .then((list) => {
        if (cancelled || !Array.isArray(list)) return;
        for (const ev of list) {
          upsertModelDownload(ev);
        }
      })
      .catch(() => {});

    listen<import("./types/graph").ModelDownloadEvent>("loors://model-download", (ev) => {
      if (cancelled) return;
      upsertModelDownload(ev.payload);
      if (ev.payload.stage === "done") {
        window.dispatchEvent(new CustomEvent("loors:models-changed"));
      }
    })
      .then((fn) => {
        if (cancelled) {
          fn();
        } else {
          unlisten = fn;
        }
      })
      .catch(() => {});

    return () => {
      cancelled = true;
      if (unlisten) unlisten();
    };
  }, [upsertModelDownload]);

  useEffect(() => {
    let cancelled = false;
    let unlisten: (() => void) | undefined;
    listen<EngineEvent>("loors://engine-event", (event) => {
      if (!cancelled) applyEngineEvent(event.payload);
    })
      .then((fn) => {
        if (cancelled) {
          fn();
        } else {
          unlisten = fn;
        }
      })
      .catch(() => {
        // Running outside Tauri (plain Vite browser preview)
      });

    return () => {
      cancelled = true;
      if (unlisten) unlisten();
    };
  }, [applyEngineEvent]);

  useEffect(() => {
    let cancelled = false;
    let unlisten: (() => void) | undefined;
    let clearTimer: ReturnType<typeof setTimeout> | undefined;
    listen<ModelLoadProgressEvent>("loors://model-load-progress", (event) => {
      if (cancelled) return;
      if (clearTimer) clearTimeout(clearTimer);
      const p = event.payload;
      if (p.stage === "ready" || p.stage === "unloaded") {
        setModelLoadProgress(p);
        clearTimer = setTimeout(() => {
          if (!cancelled) setModelLoadProgress(null);
        }, 1400);
      } else if (p.stage === "crashed") {
        applyEngineEvent({ type: "model_state", loaded: false, model_name: null, context_size: null });
        setModelLoadProgress(null);
      } else if (p.stage === "error" || p.stage === "cancelled") {
        setModelLoadProgress(null);
      } else {
        setModelLoadProgress(p);
      }
    })
      .then((fn) => {
        if (cancelled) fn();
        else unlisten = fn;
      })
      .catch(() => {});

    return () => {
      cancelled = true;
      if (clearTimer) clearTimeout(clearTimer);
      if (unlisten) unlisten();
    };
  }, [setModelLoadProgress, applyEngineEvent]);

  const focusHarnessNode = (id: string) => {
    setSelectedNodeId(id);
    setRightPanelOpen(true);
    setRightPanelTab("inspector");
    void fitView({ nodes: [{ id }], minZoom: 0.75, maxZoom: 1.15, padding: 0.4, duration: 200 });
  };

  const showEdgeLabels = canvasZoom >= 0.7;
  const displayEdges = useMemo(() => {
    const kindById = new Map(nodes.map((node) => [node.id, node.data.kind]));
    return edges.map((edge) => {
      const sourceKind = kindById.get(edge.source);
      const resource = Boolean(edge.sourceHandle?.endsWith("_ref")
        || (sourceKind && isResourceKind(sourceKind) && edge.sourceHandle !== "exec"));
      const connected = edge.source === selectedNodeId || edge.target === selectedNodeId;
      const highlighted = connected && edge.id === inspectorEdgeId && rightPanelTab === "inspector" && !rightPanelCollapsed;
      const stroke = highlighted ? "var(--accent-fg)" : edge.style?.stroke ?? (resource ? "var(--muted)" : "var(--text)");
      const retryLabel = edge.sourceHandle === "retry" && (!edge.label || edge.label === "loop retry");
      return {
        ...edge,
        markerEnd: edge.markerEnd ?? (resource ? undefined : {
          type: MarkerType.ArrowClosed, color: stroke, width: 15, height: 15,
        }),
        label: retryLabel
          ? (connected || showEdgeLabels ? (locale === "es" ? "Reintentar" : "Retry") : undefined)
          : edge.label,
        className: connected
          ? [edge.className, "is-connected-to-selection"].filter(Boolean).join(" ")
          : edge.className,
        style: {
          ...edge.style,
          stroke,
          strokeDasharray: edge.style?.strokeDasharray ?? (resource ? "5 4" : undefined),
          opacity: connected ? 1 : dimResourceEdges && resource ? 0.35 : edge.style?.opacity ?? 1,
          strokeWidth: highlighted ? 4 : connected ? 3 : edge.style?.strokeWidth ?? (resource ? 1.4 : 2.4),
        },
      };
    });
  }, [edges, nodes, dimResourceEdges, selectedNodeId, showEdgeLabels, locale, inspectorEdgeId, rightPanelTab, rightPanelCollapsed]);

  useEffect(() => {
    const canvas = canvasRef.current;
    if (appMode !== "harness" || !nodesInitialized || !canvas) return;
    const observer = new ResizeObserver(([entry]) => {
      if (!entry.contentRect.width || !entry.contentRect.height) return;
      observer.disconnect();
      const savedViewport = harnessViewports.current.get(activeHarnessTabId);
      if (savedViewport) void setViewport(savedViewport);
      else fitReadable(entry.contentRect.width, entry.contentRect.height);
    });
    observer.observe(canvas);
    return () => observer.disconnect();
  }, [appMode, activeHarnessTabId, nodesInitialized, fitReadable, setViewport]);

  const readiness = useMemo(() => getHarnessReadiness(nodes, edges, locale), [nodes, edges, locale]);

  const openSetupChecklist = () => {
    setRightPanelOpen(true);
    setRightPanelTab("inspector");
    setSelectedNodeId(null);
  };

  const harnessNameFrom = (text: string) =>
    text
      .normalize("NFD")
      .replace(/\p{Diacritic}/gu, "")
      .toLowerCase()
      .replace(/[^a-z0-9]+/g, " ")
      .trim()
      .split(" ")
      .slice(0, 5)
      .join("-") || (locale === "es" ? "nuevo-arnes" : "new-harness");

  const launcherHandlers = {
    onBasic: () => {
      setLauncherOpen(false);
      createHarnessTab();
      openSetupChecklist();
    },
    onTemplate: (templateId: string, useDemo: boolean) => {
      setLauncherOpen(false);
      loadTemplate(templateId, useDemo);
      openSetupChecklist();
    },
    onDescribe: (description: string) => {
      setLauncherOpen(false);
      createHarnessTab();
      setWorkflowName(harnessNameFrom(description));
      setSelectedNodeId(null);
      setRightPanelOpen(true);
      setRightPanelTab("architect");
      setArchitectSeedPrompt(description, true);
    },
  };

  const handleRun = async (startNodeId?: string) => {
    setBanner(null);

    if (agentRunning) {
      const stopFirst = window.confirm(
        locale === "es"
          ? "El Modo Agente está respondiendo ahora mismo usando la GPU local.\n¿Detener al Agente para liberar la GPU y ejecutar este Arnés?"
          : "Agent Mode is responding right now on the local GPU.\nStop the agent to free the GPU and run this harness?"
      );
      if (!stopFirst) return;
      try {
        await invoke("stop_agent_turn");
      } catch {
        // ignore
      }
    }

    let graph = exportWorkflow();

    // A harness imported from outside may name cloud models: running it sends
    // prompts and workspace content to those providers on the user's own keys.
    // Ask once per imported harness, listing the models it uses now.
    const reviewTabId = useGraphStore.getState().activeHarnessTabId;
    if (useGraphStore.getState().cloudReviewByTab[reviewTabId]) {
      const models = remoteCloudModelsInNodes(graph.nodes);
      if (models.length > 0) {
        const list = models
          .map((m) => {
            const parsed = parseCloudModelPath(m);
            return `  • ${parsed ? `${parsed.providerId} · ${parsed.modelId}` : m}`;
          })
          .join("\n");
        const proceed = window.confirm(
          locale === "es"
            ? `Este arnés viene de fuera de Loors y usa modelos cloud:\n${list}\n\nAl ejecutarlo, sus prompts y el contenido del workspace que procese se enviarán a estos proveedores, y se gastará crédito de tus API keys.\n\n¿Ejecutarlo?`
            : `This harness came from outside Loors and uses cloud models:\n${list}\n\nRunning it sends its prompts and the workspace content it processes to these providers, and spends credit on your API keys.\n\nRun it?`
        );
        if (!proceed) return;
      }
      useGraphStore.getState().acknowledgeCloudReview(reviewTabId);
    }

    // Prevent accidentally running on "." (loors/src-tauri) — prompt user to pick a real project folder first
    const ti = graph.nodes.find((n) => n.data.kind === "task_input");
    const ws = String(ti?.data.config.workspace ?? "").trim();
    if (ti && (ws === "" || ws === ".")) {
      try {
        const picked = await invoke<string | null>("pick_folder", { initialDir: null });
        if (!picked) {
          setBanner(locale === "es" ? "Elige una carpeta de proyecto antes de ejecutar." : "Choose a project folder before running.");
          return;
        }
        updateNodeConfig(ti.id, { workspace: picked });
        graph = {
          ...graph,
          nodes: graph.nodes.map((n) =>
            n.id === ti.id
              ? { ...n, data: { ...n.data, config: { ...n.data.config, workspace: picked } } }
              : n
          ),
        };
      } catch {
        // fallback if picker unavailable
      }
    }

    const issues = validateGraphBeforeRun(graph.nodes, graph.edges, locale);
    if (issues.length > 0) {
      setBanner(`${issues[0].title}: ${issues[0].message}`);
      if (issues[0].nodeId) setSelectedNodeId(issues[0].nodeId);
      else setSelectedNodeId(null);
      setRightPanelOpen(true);
      setRightPanelTab("inspector");
      return;
    }

    try {
      const trigNode = graph.nodes.find((n) => n.data.kind === "trigger");
      if (trigNode) {
        const tType = String(trigNode.data.config.triggerType ?? "webhook");
        const port = Number(trigNode.data.config.webhookPort ?? 14290);
        const mins = Math.max(1, Number(trigNode.data.config.intervalMinutes ?? 30));
        if (tType === "telegram") {
          const botToken = String(trigNode.data.config.botToken ?? "").trim();
          const allowedChatId = String(trigNode.data.config.allowedChatId ?? "").trim();
          await invoke("start_telegram_trigger", {
            botToken,
            allowedChatId,
            graph,
            backend: selectedBackend,
          });
          setTriggerArmed(true);
          setConsoleOpen(true);
          setBanner(locale === "es"
            ? "Bot de Telegram escuchando mensajes. Envía un mensaje a tu bot para disparar el arnés."
            : "Telegram bot is listening. Send your bot a message to trigger the harness.");
          return;
        }
        if (tType === "cron") {
          const cronExpr = String(trigNode.data.config.cronExpr ?? "0 * * * *").trim();
          await invoke("start_cron_trigger", {
            cronExpr,
            graph,
            backend: selectedBackend,
          });
          setTriggerArmed(true);
          setConsoleOpen(true);
          setBanner(locale === "es"
            ? `Trigger Cron activo (${cronExpr} UTC). El arnés se disparará automáticamente en cada programación.`
            : `Cron trigger active (${cronExpr} UTC). The harness will fire automatically on schedule.`);
          return;
        }
        if (tType === "email") {
          await invoke("start_email_trigger", {
            graph,
            backend: selectedBackend,
          });
          setTriggerArmed(true);
          setConsoleOpen(true);
          setBanner(locale === "es"
            ? "Trigger de Email activo y escuchando nuevos correos."
            : "Email trigger active and listening for incoming emails.");
          return;
        }
        if (tType === "interval") {
          await invoke("start_interval_trigger", {
            minutes: mins,
            graph,
            backend: selectedBackend,
          });
          setTriggerArmed(true);
        } else {
          const authToken = String(trigNode.data.config.webhookToken ?? "").trim();
          await invoke("start_webhook_trigger", {
            port,
            graph,
            backend: selectedBackend,
            authToken,
          });
          setTriggerArmed(true);
        }
      }

      prepareRun();
      await invoke<string>("start_workflow", {
        graph,
        backend: selectedBackend,
        startNodeId: startNodeId ?? null,
        tabId: activeHarnessTabId,
      });
    } catch (err) {
      setBanner(
        typeof err === "string"
          ? err
          : locale === "es"
            ? "Ejecuta Loors con Tauri (`npm run tauri dev`) para lanzar el motor Rust."
            : "Run Loors with Tauri (`npm run tauri dev`) to start the Rust engine."
      );
      applyEngineEvent({
        type: "run_finished",
        tabId: activeHarnessTabId,
        run_id: "local",
        outcome: "failed",
        total_iterations: 0,
        summary: "Backend Tauri no disponible en modo navegador.",
      });
    }
  };

  const handleStop = async (targetTabId?: string) => {
    const tid = targetTabId ?? activeHarnessTabId;
    try {
      await invoke("stop_workflow", { tabId: tid });
      await invoke("stop_trigger_service");
      setTriggerArmed(false);
      return true;
    } catch {
      return false;
    }
  };

  const handleStopAgentFromTopbar = async () => {
    try {
      await invoke("stop_agent_turn");
    } catch {
      // ignore
    }
  };

  const handleUnloadModel = async () => {
    try {
      await invoke("unload_model");
      setBanner(locale === "es" ? "Modelo descargado de la VRAM." : "Model unloaded from VRAM.");
    } catch {
      // ignore
    }
  };

  const handleCanvasDrop = async (e: React.DragEvent) => {
    e.preventDefault();
    const droppedKind = e.dataTransfer.getData("application/loors-node-kind") as LoorsNodeKind;
    if (droppedKind && NODE_BLUEPRINTS[droppedKind]) {
      const flowPos = screenToFlowPosition({ x: e.clientX, y: e.clientY });
      addNode(droppedKind, flowPos);
      return;
    }

    const file = e.dataTransfer.files?.[0];
    if (!file) return;
    if (!file.name.endsWith(".json")) {
      setBanner(locale === "es" ? "Arrastra un archivo .loors.json válido." : "Drop a valid .loors.json file.");
      return;
    }
    try {
      const parsed = parseWorkflowJson(await file.text());
      importWorkflow(parsed, null, { external: true });
      setBanner(locale === "es" ? `Arnés importado: ${parsed.name}` : `Harness imported: ${parsed.name}`);
    } catch (err) {
      setBanner(err instanceof Error ? err.message : locale === "es" ? "JSON de arnés inválido." : "Invalid harness JSON.");
    }
  };

  const handlePaneDoubleClick = (e: React.MouseEvent) => {
    const target = e.target as HTMLElement;
    if (!target.classList.contains("react-flow__pane")) return;
    const flowPos = screenToFlowPosition({ x: e.clientX, y: e.clientY });
    setQuickAdd({
      screenX: e.clientX,
      screenY: e.clientY,
      flowPos,
      query: "",
    });
  };

  const isRunning = runStatus === "running";

  const [justSaved, setJustSaved] = useState(false);

  const getHarnessSnapshot = (tabId: string) => {
    const state = useGraphStore.getState();
    return tabId === state.activeHarnessTabId
      ? state
      : state.harnessTabs.find((tab) => tab.id === tabId);
  };

  const saveHarness = (tabId: string, fromArchitect = false) => {
    const revision = (snapshot: NonNullable<ReturnType<typeof getHarnessSnapshot>>) =>
      workflowRevision({ schemaVersion: 1, name: snapshot.workflowName, nodes: snapshot.nodes, edges: snapshot.edges });
    const applied = fromArchitect ? getHarnessSnapshot(tabId) : null;
    const save = saveQueue.current.then(async () => {
      const snapshot = getHarnessSnapshot(tabId);
      if (!snapshot) return false;
      if (applied && (revision(snapshot) !== revision(applied)
        || snapshot.savedLibraryName !== applied.savedLibraryName)) return false;
      const linkedName = snapshot.savedLibraryName;
      const workflowName = snapshot.workflowName.trim() || linkedName || "harness";
      const name = linkedName || workflowName;
      const path = await invoke<string>("save_workflow_to_library", {
        name,
        createOnly: !linkedName,
        content: JSON.stringify({
          schemaVersion: 1,
          name: workflowName,
          exportedAt: new Date().toISOString(),
          nodes: snapshot.nodes,
          edges: snapshot.edges,
        }, null, 2),
      });
      const current = getHarnessSnapshot(tabId);
      if (!current) return false;
      const unchanged = current.savedLibraryName === linkedName && (fromArchitect
        ? revision(current) === revision(snapshot)
        : current.nodes === snapshot.nodes && current.edges === snapshot.edges
          && current.workflowName === snapshot.workflowName);
      if (!unchanged) return false;
      const state = useGraphStore.getState();
      if (state.activeHarnessTabId === tabId) {
        state.markSaved(name);
      } else {
        useGraphStore.setState({
          harnessTabs: state.harnessTabs.map((tab) =>
            tab.id === tabId ? { ...tab, savedLibraryName: name, dirty: false } : tab
          ),
        });
      }
      return { name, path };
    });
    saveQueue.current = save.then(() => {}, () => {});
    return save;
  };

  const saveFailure = (error: unknown) =>
    typeof error === "string" ? error : error instanceof Error ? error.message
      : locale === "es" ? "No se pudo guardar el arnés." : "Could not save the harness.";

  const handleSaveWorkflow = async (silent = false) => {
    const tabId = activeHarnessTabId;
    try {
      const saved = await saveHarness(tabId);
      if (saved && !silent) {
        setJustSaved(true);
        window.setTimeout(() => setJustSaved(false), 1600);
      }
    } catch (error) {
      setBanner(saveFailure(error));
    }
  };

  const dismissHarnessClose = () => {
    setPendingHarnessClose(null);
    setCloseError(null);
  };

  const finishHarnessClose = async (tabId: string, save: boolean, discard = false) => {
    if (closeInProgress.current) return;
    closeInProgress.current = true;
    setClosingHarnessId(tabId);
    setCloseError(null);
    try {
      if (save && !(await saveHarness(tabId))) {
        throw new Error(locale === "es"
          ? "El arnés cambió mientras se guardaba. Vuelve a guardar antes de cerrar."
          : "The harness changed during saving. Save again before closing.");
      }
      if (getHarnessSnapshot(tabId)?.runStatus === "running" && !(await handleStop(tabId))) {
        throw new Error(locale === "es" ? "No se pudo detener la ejecución." : "Could not stop the run.");
      }
      if (!discard && getHarnessSnapshot(tabId)?.dirty) {
        throw new Error(locale === "es" ? "Hay cambios sin guardar." : "There are unsaved changes.");
      }
      closeHarnessTab(tabId);
      harnessViewports.current.delete(tabId);
      dismissHarnessClose();
    } catch (error) {
      setPendingHarnessClose(tabId);
      setCloseError(saveFailure(error));
    } finally {
      closeInProgress.current = false;
      setClosingHarnessId(null);
    }
  };

  const requestHarnessClose = (tabId: string) => {
    const tab = getHarnessSnapshot(tabId);
    if (!tab || closeInProgress.current) return;
    if (!tab.dirty || (autoSaveHarnesses && tab.savedLibraryName)) {
      void finishHarnessClose(tabId, tab.dirty);
    } else {
      setPendingHarnessClose(tabId);
    }
  };

  // Auto-save active library harness after 1.5s of inactivity when enabled in Settings
  useEffect(() => {
    if (!autoSaveHarnesses || !dirty || !savedLibraryName) return;
    const id = window.setTimeout(() => {
      void handleSaveWorkflow(true);
    }, 1500);
    return () => window.clearTimeout(id);
  }, [activeHarnessTabId, autoSaveHarnesses, dirty, savedLibraryName, nodes, edges, workflowName]);

  // Harness keyboard shortcuts
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (appMode !== "harness" || !(e.ctrlKey || e.metaKey) || e.altKey) return;
      if (e.defaultPrevented || e.isComposing || document.querySelector("dialog.loors-dialog[open]")) return;
      const key = e.key.toLowerCase();
      if (key === "s") {
        e.preventDefault();
        void handleSaveWorkflow(false);
        return;
      }
      if (key !== "z" && key !== "y") return;
      if (e.target instanceof HTMLElement
        && (e.target.isContentEditable || e.target.closest("input, textarea, select, [role='textbox']"))) return;

      e.preventDefault();
      const store = useGraphStore.getState();
      if (key === "y" || e.shiftKey) store.redoGraphEdit();
      else store.undoGraphEdit();
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [activeHarnessTabId, appMode, locale]);

  const runningHarnessCount = harnessTabs.filter(
    (tab) => (tab.id === activeHarnessTabId ? runStatus : tab.runStatus) === "running"
  ).length;
  const anyHarnessRunning = runningHarnessCount > 0;

  const statusCluster = (
    <div className="header-status">
            {appMode === "agent" && anyHarnessRunning && (
              <div className="bg-run-pill is-harness">
                <span className="live-pulse" />
                <span>
                  {locale === "es"
                    ? runningHarnessCount > 1
                      ? `${runningHarnessCount} arneses ejecutándose`
                      : "Arnés ejecutándose"
                    : runningHarnessCount > 1
                      ? `${runningHarnessCount} harnesses running`
                      : "Harness running"}
                </span>
                <button
                  type="button"
                  className="bg-pill-link"
                  onClick={() => setAppMode("harness")}
                >
                  {locale === "es" ? "Ver" : "View"}
                </button>
                <button
                  type="button"
                  className="vram-unload"
                  title={locale === "es" ? "Detener todos los arneses" : "Stop all harnesses"}
                  onClick={() => void invoke("stop_workflow", { tabId: null }).catch(() => {})}
                >
                  <Square size={12} />
                </button>
              </div>
            )}
  
            {appMode === "harness" && agentRunning && (
              <div className="bg-run-pill is-agent">
                <span className="live-pulse" />
                <span className="truncate-text" style={{ maxWidth: 160 }}>
                  {locale === "es" ? "Agente" : "Agent"}: {agentActiveTitle || (locale === "es" ? "respondiendo" : "responding")}
                </span>
                <button
                  type="button"
                  className="bg-pill-link"
                  onClick={() => setAppMode("agent")}
                >
                  {locale === "es" ? "Ver" : "View"}
                </button>
                <button
                  type="button"
                  className="vram-unload"
                  title={locale === "es" ? "Detener agente" : "Stop agent"}
                  aria-label={locale === "es" ? "Detener agente" : "Stop agent"}
                  onClick={() => void handleStopAgentFromTopbar()}
                >
                  <Square size={12} />
                </button>
              </div>
            )}
            {modelLoadProgress &&
            (modelLoadProgress.stage === "unloading" ||
              modelLoadProgress.stage === "starting" ||
              modelLoadProgress.stage === "loading") ? (
              <div
                className="model-vram-pill is-loading-model"
                title={modelLoadProgress.message}
              >
                <RefreshCw size={12} className="spin u-info u-shrink-0" />
                <div className="topbar-load-col">
                  <div className="topbar-load-row">
                    <span className="model-vram-name truncate-text" style={{ maxWidth: 160 }}>
                      {modelLoadProgress.stage === "unloading"
                        ? locale === "es"
                          ? `Liberando ${parseGgufMetadata(modelLoadProgress.model_name).baseName}…`
                          : `Unloading ${parseGgufMetadata(modelLoadProgress.model_name).baseName}…`
                        : modelLoadProgress.message.startsWith("Restoring previous model")
                          ? locale === "es"
                            ? `No se pudo cargar el nuevo modelo; restaurando ${parseGgufMetadata(modelLoadProgress.model_name).baseName}`
                            : `The new model failed to load; restoring ${parseGgufMetadata(modelLoadProgress.model_name).baseName}`
                        : locale === "es"
                          ? `Cargando ${parseGgufMetadata(modelLoadProgress.model_name).baseName}`
                          : `Loading ${parseGgufMetadata(modelLoadProgress.model_name).baseName}`}
                    </span>
                    {modelLoadProgress.percent != null && (
                      <span className="topbar-load-pct tabular-nums">
                        {modelLoadProgress.percent}%
                      </span>
                    )}
                  </div>
                  <div className="topbar-load-track">
                    <div
                      className="topbar-load-fill"
                      style={{ width: `${Math.max(4, modelLoadProgress.percent ?? 10)}%` }}
                    />
                  </div>
                </div>
              </div>
            ) : loadedModelName ? (
              (() => {
                const meta = parseGgufMetadata(loadedModelName);
                const loadedLabel = locale === "es" ? "Cargado" : "Loaded";
                return (
                  <div
                    className="model-vram-pill"
                    title={`${loadedLabel}: ${loadedModelName} (${loadedContextSize ?? ""} ctx · ${activeRuntimeLabel})`}
                  >
                    <span className="model-vram-indicator" aria-hidden="true" />
                    <span className="model-vram-name">{loadedLabel}: {meta.baseName}</span>
                    <span className="runtime-mini-tag">{activeRuntimeLabel}</span>
                    <button
                      type="button"
                      className="vram-unload"
                      title={locale === "es" ? "Liberar modelo de la VRAM" : "Unload model from VRAM"}
                      onClick={handleUnloadModel}
                    >
                      <X size={12} />
                    </button>
                  </div>
                );
              })()
            ) : null}
    </div>
  );

  return (
    <div className="loors-shell">
      <nav className="app-rail" aria-label={locale === "es" ? "Navegación principal" : "Main navigation"}>
        <div className="app-rail-brand" title="Loors">
          <RefreshCw
            size={18}
            className={`brand-icon ${anyHarnessRunning || agentRunning ? "spin" : ""}`}
          />
        </div>
        <div className="app-rail-group" role="tablist" aria-orientation="vertical" aria-label={locale === "es" ? "Modo de trabajo" : "Work mode"}>
          <button
            type="button"
            role="tab"
            aria-selected={appMode === "agent"}
            aria-label={t("nav.agent")}
            className={`app-rail-btn ${appMode === "agent" ? "active" : ""}`}
            title={`${t("nav.agent")} (Ctrl+1)`}
            onClick={() => setAppMode("agent")}
          >
            <MessageSquare size={18} />
            <span className="app-rail-label">{t("nav.agent")}</span>
            {agentRunning && <span className="app-rail-dot" />}
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={appMode === "harness"}
            aria-label={t("nav.harnesses")}
            className={`app-rail-btn ${appMode === "harness" ? "active" : ""}`}
            title={`${t("nav.harnesses")} (Ctrl+2)`}
            onClick={() => setAppMode("harness")}
          >
            <Workflow size={18} />
            <span className="app-rail-label">Studio</span>
            {anyHarnessRunning && <span className="app-rail-dot amber" />}
          </button>
        </div>
        <div className="app-rail-spacer" />
        <button
          type="button"
          className="app-rail-btn"
          aria-label={leftPanelOpen ? (locale === "es" ? "Ocultar panel izquierdo" : "Hide left panel") : (locale === "es" ? "Mostrar panel izquierdo" : "Show left panel")}
          title={`${leftPanelOpen ? (locale === "es" ? "Ocultar panel izquierdo" : "Hide left panel") : (locale === "es" ? "Mostrar panel izquierdo" : "Show left panel")} (Ctrl+B)`}
          onClick={() => setLeftPanelOpen(!leftPanelOpen)}
        >
          {leftPanelOpen ? <PanelLeftClose size={18} /> : <PanelLeftOpen size={18} />}
        </button>
        <button
          type="button"
          className="app-rail-btn"
          aria-label={rightPanelOpen ? (locale === "es" ? "Ocultar panel derecho" : "Hide right panel") : (locale === "es" ? "Mostrar panel derecho" : "Show right panel")}
          title={`${rightPanelOpen ? (locale === "es" ? "Ocultar panel derecho" : "Hide right panel") : (locale === "es" ? "Mostrar panel derecho" : "Show right panel")} (Ctrl+Shift+B)`}
          onClick={() => setRightPanelOpen(!rightPanelOpen)}
        >
          {rightPanelOpen ? <PanelRightClose size={18} /> : <PanelRightOpen size={18} />}
        </button>
        <span className="app-rail-sep" aria-hidden="true" />
        {!isTauriDesktop() && (
        <button
          type="button"
          className="app-rail-btn"
          aria-label={locale === "es" ? "Bandeja" : "Inbox"}
          title={locale === "es" ? "Bandeja: aprobaciones y flujos publicados" : "Inbox: approvals and published workflows"}
          onClick={() => setInboxOpen(true)}
        >
          <Inbox size={18} />
        </button>
        )}
        <button
          type="button"
          className="app-rail-btn"
          aria-label={t("models.title")}
          title={t("nav.modelsTooltip")}
          onClick={() => {
            setSettingsTab("models");
            setSettingsOpen(true);
          }}
        >
          <Boxes size={18} />
        </button>
        <button
          type="button"
          className="app-rail-btn"
          aria-label={locale === "es" ? "Configuración" : "Settings"}
          title={
            updateInfo?.updateAvailable
              ? `${locale === "es" ? "Configuración" : "Settings"} · v${updateInfo.latestVersion}`
              : locale === "es" ? "Configuración" : "Settings"
          }
          onClick={() => {
            setSettingsTab(updateInfo?.updateAvailable ? "updates" : "general");
            setSettingsOpen(true);
          }}
        >
          <Settings size={18} />
          {updateInfo?.updateAvailable && <span className="app-rail-dot" />}
        </button>
      </nav>

      <div className="loors-main">

      <RecoveryNotice spanish={locale === "es"} />

      <div
        className="agent-mode-shell"
        style={{ display: appMode === "agent" ? "flex" : "none" }}
      >
        <Suspense fallback={<div style={{ flex: 1, minHeight: 0 }} />}>
          <AgentWorkspaceView headerExtras={statusCluster} />
        </Suspense>
      </div>

      <div
        className="loors-workspace"
        style={{
          display: appMode === "harness" ? "grid" : "none",
          gridTemplateColumns: [
            paletteHidden ? null : `minmax(0, min(${harnessLeftWidth}px, 22vw))`,
            paletteHidden ? null : "4px",
            "minmax(0, 1fr)",
            rightPanelCollapsed ? null : "4px",
            rightPanelCollapsed ? null : inspectorExpanded ? "min(680px, 62%)" : `minmax(0, min(${harnessRightWidth}px, 34vw))`,
          ]
            .filter(Boolean)
            .join(" "),
        }}
      >
        <Sidebar collapsed={paletteHidden} />
        {!paletteHidden && (
          <PanelResizer
            label={locale === "es" ? "Ajustar panel izquierdo" : "Resize left panel"}
            side="left"
            width={harnessLeftWidth}
            min={190}
            max={440}
            defaultWidth={256}
            storageKey="loors_harness_left_w"
            onResize={setHarnessLeftWidth}
          />
        )}

        <div className="loors-center">
          {appMode === "harness" && dirty && draftPersistenceError && (
            <div role="alert" className="draft-persistence-warning" style={{
              display: "flex", alignItems: "center", gap: 8, padding: "8px 12px",
              color: "var(--color-warning, #fbbf24)", background: "rgba(120, 53, 15, 0.22)",
              borderBottom: "1px solid rgba(251, 191, 36, 0.28)", fontSize: 12,
            }}>
              <AlertTriangle size={15} aria-hidden="true" />
              {locale === "es"
                ? "No se pudo guardar una copia local del borrador. Los cambios sin guardar podrían perderse al cerrar Studio."
                : "A local draft copy could not be saved. Unsaved changes may be lost when Studio closes."}
            </div>
          )}
          <div className="harness-tabbar harness-header" role="tablist" aria-label="Harness tabs">
            <div className="harness-tabs-scroll">
              {harnessTabs.map((tab, tabIndex) => {
                const isActive = tab.id === activeHarnessTabId;
                const status = isActive ? runStatus : tab.runStatus;
                const title = isActive ? workflowName : tab.workflowName;
                const duplicateTitle = harnessTabs.some((other) => other.id !== tab.id && (
                  other.id === activeHarnessTabId ? workflowName : other.workflowName
                ) === title);
                const visibleTitle = duplicateTitle ? `${tabIndex + 1}. ${title}` : title;
                const tabDirty = isActive ? dirty : tab.dirty;
                const tabSavedName = isActive ? savedLibraryName : tab.savedLibraryName;
                const documentStatus = tabDirty
                  ? (locale === "es" ? "Cambios sin guardar" : "Unsaved changes")
                  : tabSavedName ? (locale === "es" ? "Guardado" : "Saved") : "";
                const hasGate = Boolean(isActive ? pendingGate : tab.pendingGate);
                return (
                  <div
                    key={tab.id}
                    role="tab"
                    aria-selected={isActive}
                    className={`harness-tab ${isActive ? "active" : ""} ${status === "running" ? "is-running" : ""}`}
                    tabIndex={0}
                    title={[visibleTitle, documentStatus].filter(Boolean).join(" · ")}
                    onKeyDown={(event) => {
                      if (event.target !== event.currentTarget || !["Enter", " "].includes(event.key)) return;
                      event.preventDefault();
                      if (!isActive) switchHarnessTab(tab.id);
                    }}
                    onClick={() => {
                      if (!isActive) {
                        switchHarnessTab(tab.id);
                      }
                    }}
                  >
                    <span
                      className={`harness-tab-dot ${
                        hasGate
                          ? "gate"
                          : status === "running"
                            ? "running"
                            : status === "completed"
                              ? "done"
                              : status === "failed"
                                ? "failed"
                                : ""
                      }`}
                    />
                    {isActive && renamingHarness ? (
                      <input
                        className="harness-tab-rename"
                        autoFocus
                        value={workflowName}
                        aria-label={locale === "es" ? "Nombre del arnés" : "Harness name"}
                        onClick={(e) => e.stopPropagation()}
                        onChange={(e) => setWorkflowName(e.target.value)}
                        onBlur={() => setRenamingHarness(false)}
                        onKeyDown={(e) => {
                          e.stopPropagation();
                          if (e.key === "Enter" || e.key === "Escape") setRenamingHarness(false);
                        }}
                      />
                    ) : (
                      <span
                        className="harness-tab-title truncate-text"
                        onDoubleClick={() => { if (isActive) setRenamingHarness(true); }}
                      >
                        {visibleTitle || (locale === "es" ? "Arnés" : "Harness")}
                      </span>
                    )}
                    {tabDirty && <span className="harness-tab-unsaved" aria-label={documentStatus} />}
                    <button
                      type="button"
                      className="harness-tab-close"
                      disabled={closingHarnessId === tab.id}
                      title={locale === "es" ? "Cerrar pestaña" : "Close tab"}
                      onClick={(e) => {
                        e.stopPropagation();
                        requestHarnessClose(tab.id);
                      }}
                    >
                      <X size={12} />
                    </button>
                  </div>
                );
              })}
              <button
                type="button"
                className="harness-tab-add"
                aria-label={locale === "es" ? "Nuevo flujo" : "New workflow"}
                title={locale === "es" ? "Nuevo flujo" : "New workflow"}
                onClick={() => { setStudioWelcome(false); setLauncherOpen(true); }}
              >
                <Plus size={14} />
              </button>
            </div>
            {harnessNotice?.tabId === activeHarnessTabId && (
              <span className="harness-tab-notice" role="status" title={harnessNotice.text}>{harnessNotice.text}</span>
            )}
            <div className="harness-header-actions">
              {statusCluster}
              <button
                type="button"
                className="icon-btn"
                title={t("nav.library")}
                aria-label={t("nav.library")}
                onClick={() => setIoOpen(true)}
              >
                <FolderOpen size={16} />
              </button>
              <button
                type="button"
                className="icon-btn harness-save-btn"
                title={justSaved ? (locale === "es" ? "Guardado" : "Saved") : (locale === "es" ? "Guardar arnés (Ctrl+S)" : "Save harness (Ctrl+S)")}
                aria-label={locale === "es" ? "Guardar arnés" : "Save harness"}
                onClick={() => void handleSaveWorkflow(false)}
              >
                {justSaved ? <Check size={16} className="u-success" /> : <Save size={16} />}
                {dirty && !justSaved && <span className="harness-save-dot" />}
              </button>
              <span className="header-sep" aria-hidden="true" />
              {isRunning || triggerArmed ? (
                <button type="button" className="btn-danger" onClick={() => void handleStop()}>
                  <Square size={14} />
                  <span>{t("nav.stop")}</span>
                </button>
              ) : !readiness.ready ? (
                <button
                  type="button"
                  className="btn-secondary run-needs-setup"
                  title={locale === "es" ? "Completa la configuración para poder ejecutar" : "Finish setup to run"}
                  onClick={openSetupChecklist}
                >
                  <CircleAlert size={16} />
                  <span>
                    {locale === "es"
                      ? readiness.missing === 1 ? "Falta 1 paso" : `Faltan ${readiness.missing} pasos`
                      : readiness.missing === 1 ? "1 step left" : `${readiness.missing} steps left`}
                  </span>
                </button>
              ) : (
                <button type="button" className="btn-primary" onClick={() => handleRun()}>
                  <Play size={14} />
                  <span>{t("nav.run")}</span>
                </button>
              )}
            </div>
          </div>

          <main
            ref={canvasRef}
            className="loors-canvas"
            onDragOver={(e) => e.preventDefault()}
            onDrop={handleCanvasDrop}
            onDoubleClick={handlePaneDoubleClick}
          >
            <ReactFlow
              className={canvasZoom < 0.7 ? "canvas-overview" : undefined}
              nodes={nodes}
              edges={displayEdges}
              nodeTypes={nodeTypes}
              onNodesChange={onNodesChange}
              onEdgesChange={onEdgesChange}
              onConnect={onConnect}
              isValidConnection={(connection) => {
                const source = connection.sourceHandle ?? "exec";
                return arePortsCompatible(connection.sourceHandle, connection.targetHandle)
                  && (source.endsWith("_ref") || !displayEdges.some((edge) =>
                    edge.source === connection.source && (edge.sourceHandle ?? "exec") === source
                  ));
              }}
              onConnectEnd={(_, connection) => {
                if (connection.isValid || !connection.fromHandle || !connection.toHandle) return;
                if (!arePortsCompatible(connection.fromHandle.id, connection.toHandle.id)) {
                  setBanner(locale === "es"
                    ? "Los puertos de recursos deben ser del mismo tipo."
                    : "Resource ports must have the same type.");
                } else {
                  const source = connection.fromHandle.type === "source" ? connection.fromHandle : connection.toHandle;
                  const port = source.id ?? "exec";
                  if (!port.endsWith("_ref") && displayEdges.some((edge) =>
                    edge.source === source.nodeId && (edge.sourceHandle ?? "exec") === port
                  )) {
                    setBanner(locale === "es"
                      ? "Este puerto ya tiene una salida de flujo."
                      : "This port already has an outgoing flow connection.");
                  }
                }
              }}
              onNodeClick={(_, node) => {
                setSelectedNodeId(node.id);
                setRightPanelTab("inspector");
                setQuickAdd(null);
              }}
              onPaneClick={() => {
                setSelectedNodeId(null);
                setQuickAdd(null);
              }}
              deleteKeyCode={["Backspace", "Delete"]}
              onBeforeDelete={async ({ nodes, edges }) => {
                useGraphStore.getState().deleteGraphElements(
                  nodes.map((node) => node.id),
                  edges.map((edge) => edge.id),
                );
                return false;
              }}
              onViewportChange={(viewport) => setCanvasZoom(viewport.zoom)}
              onMoveEnd={(_, viewport) => {
                if (appMode === "harness" && canvasRef.current?.clientWidth) {
                  harnessViewports.current.set(activeHarnessTabId, viewport);
                }
              }}
              minZoom={0.2}
              colorMode={resolvedTheme}
            >
              <Background gap={22} size={1} color="var(--line)" />
              {!consoleOpen && (
                <MiniMap
                  nodeColor="var(--muted)"
                  nodeStrokeWidth={0}
                  nodeBorderRadius={3}
                  maskColor="color-mix(in srgb, var(--scrim) 70%, transparent)"
                  pannable
                  zoomable
                />
              )}
              <Panel position="bottom-center" className="canvas-toolbar">
                <div className="canvas-toolbar-group">
                  <button type="button" className="canvas-tool-btn" title={locale === "es" ? "Alejar" : "Zoom out"} aria-label={locale === "es" ? "Alejar" : "Zoom out"} onClick={() => zoomOut({ duration: 160 })}>
                    <Minus size={16} />
                  </button>
                  <output className="canvas-zoom tabular-nums" aria-label={locale === "es" ? "Zoom del lienzo" : "Canvas zoom"}>
                    {Math.round(canvasZoom * 100)}%
                  </output>
                  <button type="button" className="canvas-tool-btn" title={locale === "es" ? "Acercar" : "Zoom in"} aria-label={locale === "es" ? "Acercar" : "Zoom in"} onClick={() => zoomIn({ duration: 160 })}>
                    <Plus size={16} />
                  </button>
                  <button type="button" className="canvas-tool-btn" title={locale === "es" ? "Ajustar a la vista" : "Fit to view"} aria-label={locale === "es" ? "Ajustar a la vista" : "Fit to view"} onClick={() => fitView({ padding: 0.16, duration: 250 })}>
                    <Maximize size={16} />
                  </button>
                </div>
                <span className="canvas-toolbar-sep" aria-hidden="true" />
                <div className="canvas-toolbar-group">
                  <button
                    type="button"
                    className="canvas-tool-btn has-label"
                    title={t("canvas.arrange")}
                    onClick={() => {
                      autoLayout();
                      setTimeout(() => fitView({ padding: 0.16, duration: 250 }), 30);
                    }}
                  >
                    <LayoutGrid size={16} />
                    <span>{t("canvas.arrange")}</span>
                  </button>
                  <button
                    type="button"
                    className={`canvas-tool-btn ${dimResourceEdges ? "active" : ""}`}
                    aria-pressed={dimResourceEdges}
                    aria-label={locale === "es" ? "Atenuar conexiones de recursos" : "Dim resource connections"}
                    title={locale === "es" ? "Atenuar conexiones de recursos" : "Dim resource connections"}
                    onClick={() => setDimResourceEdges(!dimResourceEdges)}
                  >
                    {dimResourceEdges ? <EyeOff size={16} /> : <Eye size={16} />}
                  </button>
                  {selectedNodeId && (
                    <button
                      type="button"
                      className="canvas-tool-btn"
                      title={locale === "es" ? "Centrar selección" : "Center selection"}
                      aria-label={locale === "es" ? "Centrar selección" : "Center selection"}
                      onClick={() => focusHarnessNode(selectedNodeId)}
                    >
                      <Crosshair size={16} />
                    </button>
                  )}
                </div>
              </Panel>
            </ReactFlow>

            {quickAdd && (
              <div
                className="quick-add-menu"
                style={{
                  left: Math.min(
                    Math.max(16, quickAdd.screenX - (sidebarCollapsed ? 24 : 268)),
                    window.innerWidth - 580
                  ),
                  top: Math.min(quickAdd.screenY - 52, window.innerHeight - 360),
                }}
              >
                <input
                  type="text"
                  autoFocus
                  placeholder={quickAdd.fromNodeId
                    ? (locale === "es" ? "Añadir el siguiente paso…" : "Add the next step…")
                    : (locale === "es" ? "Añadir nodo aquí…" : "Add a node here…")}
                  value={quickAdd.query}
                  onChange={(e) =>
                    setQuickAdd({ ...quickAdd, query: e.target.value })
                  }
                  onKeyDown={(e) => {
                    if (e.key === "Escape") setQuickAdd(null);
                  }}
                />
                <div className="quick-add-list">
                  {(Object.keys(NODE_BLUEPRINTS) as LoorsNodeKind[])
                    .filter((k) => k !== "custom")
                    .filter((k) => {
                      const q = quickAdd.query.trim().toLowerCase();
                      if (!q) return true;
                      const bp = NODE_BLUEPRINTS[k];
                      return (
                        bp.label.toLowerCase().includes(q) ||
                        bp.description.toLowerCase().includes(q)
                      );
                    })
                    .slice(0, 8)
                    .map((k) => {
                      const bp = NODE_BLUEPRINTS[k];
                      return (
                        <button
                          key={k}
                          type="button"
                          className="quick-add-item"
                          onClick={() => {
                            if (quickAdd.fromNodeId) addNodeConnected(k, quickAdd.fromNodeId);
                            else addNode(k, quickAdd.flowPos);
                            setRightPanelTab("inspector");
                            setQuickAdd(null);
                          }}
                        >
                          <span
                            className="loors-node-dot"
                            style={{ background: bp.accent }}
                          />
                          <span>{bp.label}</span>
                        </button>
                      );
                    })}
                </div>
              </div>
            )}
          </main>

          <ConsolePanel onFocusNode={focusHarnessNode} />
        </div>

        {!rightPanelCollapsed && (
          !inspectorExpanded ? <PanelResizer
            label={locale === "es" ? "Ajustar panel derecho" : "Resize right panel"}
            side="right"
            width={harnessRightWidth}
            min={280}
            max={640}
            defaultWidth={360}
            storageKey="loors_harness_right_w"
            onResize={setHarnessRightWidth}
          /> : <div />
        )}

        <aside
          className={`loors-right-panel ${inspectorExpanded ? "is-wide-inspector" : ""}`}
          style={{ display: rightPanelCollapsed ? "none" : "flex" }}
        >
          <div className="right-panel-heading">
          <div className="right-panel-tabs" role="tablist">
            <button
              type="button"
              role="tab"
              aria-selected={rightPanelTab === "inspector"}
              className={`right-panel-tab ${rightPanelTab === "inspector" ? "active" : ""}`}
              onClick={() => setRightPanelTab("inspector")}
            >
              <Sliders size={14} />
              <span>{t("canvas.inspector")}</span>
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={rightPanelTab === "architect"}
              className={`right-panel-tab ${rightPanelTab === "architect" ? "active" : ""}`}
              onClick={() => setRightPanelTab("architect")}
            >
              <Sparkles size={14} className="u-accent-fg" />
              <span>{t("canvas.architect")}</span>
            </button>
          </div>

            {rightPanelTab === "inspector" && (
              <button
                type="button"
                className="icon-btn inspector-width-toggle"
                aria-pressed={inspectorExpanded}
                aria-label={locale === "es" ? "Vista amplia del Inspector" : "Wide Inspector"}
                title={locale === "es" ? "Vista amplia del Inspector" : "Wide Inspector"}
                onClick={() => setWideInspector((wide) => !wide)}
              >
                {inspectorExpanded ? <Minimize2 size={16} /> : <Maximize2 size={16} />}
              </button>
            )}
          </div>

          <div
            className="right-panel-pane"
            style={{ display: rightPanelTab === "inspector" ? "flex" : "none" }}
          >
            <Suspense fallback={<div style={{ flex: 1, minHeight: 0 }} />}>
              <Inspector key={activeHarnessTabId} onHighlightEdge={setInspectorEdgeId}
                onShowConsole={() => setConsoleOpen(true)} onStartHarness={() => { setStudioWelcome(false); setLauncherOpen(true); }} />
            </Suspense>
          </div>
          <div
            className="right-panel-pane"
            style={{ display: rightPanelTab === "architect" ? "flex" : "none" }}
          >
            <Suspense fallback={<div style={{ flex: 1, minHeight: 0 }} />}>
              <ArchitectChat
                open={true}
                onApplyGraph={(wf, opts) => {
                const state = useGraphStore.getState();
                const { activeHarnessTabId: tabId, savedLibraryName } = state;
                const restore = opts.restore;
                const libraryName = restore ? restore.libraryName : opts.isPatch ? savedLibraryName : null;
                const shouldSave = !restore || (opts.isPatch && Boolean(libraryName));
                importWorkflow(wf, libraryName, {
                  preserveModels: true,
                  preserveSelection: opts.isPatch || Boolean(restore),
                  dirty: shouldSave || Boolean(restore?.dirty),
                });
                if (!opts.isPatch && !restore) {
                  autoLayout();
                  setRightPanelTab("inspector");
                  setTimeout(() => {
                    if (useGraphStore.getState().activeHarnessTabId === tabId) {
                      fitView({ padding: 0.16, duration: 250 });
                    }
                  }, 30);
                }
                const applied = opts.summary || (locale === "es" ? `Arnés aplicado: ${wf.name}` : `Harness applied: ${wf.name}`);
                setHarnessNotice({ tabId, text: applied });
                if (shouldSave) {
                  void saveHarness(tabId, true).catch((error) => setBanner(saveFailure(error)));
                }
                }}
              />
            </Suspense>
          </div>
        </aside>
      </div>

      </div>

      <Suspense fallback={null}>
      {inboxOpen && <OperatorInbox onClose={() => setInboxOpen(false)} />}
      {settingsOpen && <SettingsModal
        open={settingsOpen}
        initialTab={settingsTab}
        updateInfo={updateInfo}
        onUpdateChecked={setUpdateInfo}
        onClose={() => setSettingsOpen(false)}
        onNotice={(msg) => setBanner(msg)}
      />}
      {ioOpen && <WorkflowIoModal
        open={ioOpen}
        onSave={() => saveHarness(activeHarnessTabId)}
        onClose={() => setIoOpen(false)}
        onNotice={(msg) => setBanner(msg)}
      />}
      </Suspense>
      {pendingHarnessClose && (
        <ModalBackdrop
          label={locale === "es" ? "Cerrar arnés" : "Close harness"}
          onClose={closingHarnessId ? undefined : dismissHarnessClose}
        >
          <div className="modal-card">
            <div className="modal-header">
              <strong>{locale === "es" ? "Cambios sin guardar" : "Unsaved changes"}</strong>
            </div>
            <div className="modal-body">
              <p>{getHarnessSnapshot(pendingHarnessClose)?.workflowName}</p>
              {closeError && <p role="alert">{closeError}</p>}
            </div>
            <div className="modal-footer harness-close-actions">
              <button type="button" className="btn-secondary" disabled={!!closingHarnessId} onClick={dismissHarnessClose}>
                {locale === "es" ? "Cancelar" : "Cancel"}
              </button>
              <button type="button" className="btn-secondary" disabled={!!closingHarnessId} onClick={() => void finishHarnessClose(pendingHarnessClose, false, true)}>
                {locale === "es" ? "Descartar" : "Discard"}
              </button>
              <button type="button" className="btn-primary" disabled={!!closingHarnessId} onClick={() => void finishHarnessClose(pendingHarnessClose, true)}>
                {closingHarnessId
                  ? locale === "es" ? "Guardando…" : "Saving…"
                  : locale === "es" ? "Guardar" : "Save"}
              </button>
            </div>
          </div>
        </ModalBackdrop>
      )}
      <NewHarnessLauncher open={launcherOpen} welcome={studioWelcome} onClose={() => setLauncherOpen(false)} {...launcherHandlers} />
      <Suspense fallback={null}><ModelTuningModal /></Suspense>
      <HumanGateModal />
      <DownloadsDock onNotice={(msg) => setBanner(msg)} />
      <div className="app-toast-region" role="status" aria-live="polite">
        {banner && (
          <div
            key={bannerSeq}
            className="app-toast"
            onMouseEnter={() => setBannerHovered(true)}
            onMouseLeave={() => setBannerHovered(false)}
          >
            <span className="app-toast-text">{banner}</span>
            <button
              type="button"
              className="app-toast-close"
              aria-label={locale === "es" ? "Cerrar aviso" : "Dismiss notice"}
              onClick={() => { setBannerHovered(false); setBannerText(null); }}
            >
              <X size={12} />
            </button>
          </div>
        )}
      </div>
      {webAuthRequired && (
        <WebAuthGate
          onAuthenticated={() => {
            setWebAuthRequired(false);
            window.location.reload();
          }}
        />
      )}
    </div>
  );
}

export function App() {
  return (
    <ReactFlowProvider>
      <LoorsStudioInner />
    </ReactFlowProvider>
  );
}
export default App;
