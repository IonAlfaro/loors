import { useState } from "react";
import { FlaskConical } from "lucide-react";
import { isTauriDesktop } from "../../lib/bridge";
import { isComplete, lastOutputs, type LastOutput } from "../../lib/lastOutputs";
import { useI18n } from "../../i18n";
import { useGraphStore } from "../../store/useGraphStore";
import { isResourceKind, type LoorsNodeKind } from "../../types/graph";

/** Steps whose test does something outside the run: sends, writes, runs a program or spends. */
const ACTS = new Set<LoorsNodeKind>([
  "shell", "agent", "email", "http_request", "database", "notify", "custom", "memory_file",
  "git_checkpoint", "knowledge_ingest", "kernel", "swarm", "parallel_map", "parallel_fanout",
  "subgraph", "verifier", "create_excel", "excel_rows", "cloud_file", "create_csv", "create_word", "create_pdf",
]);

export function TestStepButton({ nodeId, kind }: { nodeId: string; kind: LoorsNodeKind }) {
  const { locale } = useI18n();
  const L = (en: string, es: string) => (locale === "es" ? es : en);
  const workflowName = useGraphStore((s) => s.workflowName);
  const running = useGraphStore((s) => s.runStatus === "running");
  const [confirming, setConfirming] = useState(false);
  const [note, setNote] = useState("");

  if (!isTauriDesktop() || isResourceKind(kind) || kind === "task_input" || kind === "trigger") return null;

  const test = async () => {
    if (ACTS.has(kind) && !confirming) {
      setConfirming(true);
      return;
    }
    setConfirming(false);
    const found = await lastOutputs(workflowName).catch(() => new Map<string, LastOutput>());
    // A cut or masked preview is not what the step produced: the test goes without it rather
    // than with wrong data.
    const usable = [...found].filter(([, output]) => isComplete(output));
    const left = [...found].filter(([, output]) => !isComplete(output)).map(([id]) => {
      return useGraphStore.getState().nodes.find((n) => n.id === id)?.data.title ?? id;
    });
    setNote(left.length
      ? L(
        `Not passed to the test, as only part of it is kept: ${left.join(", ")}.`,
        `No se pasa a la prueba porque solo se guarda una parte: ${left.join(", ")}.`,
      )
      : "");
    const onlyStep = Object.fromEntries(usable.map(([id, output]) => [id, output.output]));
    window.dispatchEvent(new CustomEvent("loors:run-workflow", { detail: { startNodeId: nodeId, onlyStep } }));
  };

  return (
    <>
      <button
        type="button"
        className={confirming ? "btn-danger" : "btn-secondary"}
        disabled={running}
        title={L("Runs only this step, with what earlier steps produced before", "Ejecuta solo este paso, con lo que produjeron antes los anteriores")}
        onClick={() => void test()}
        onBlur={() => setConfirming(false)}
      >
        <FlaskConical size={14} />{" "}
        {confirming ? L("It really runs: confirm", "Se ejecuta de verdad: confirmar") : L("Test this step", "Probar este paso")}
      </button>
      {note && <small>{note}</small>}
    </>
  );
}
