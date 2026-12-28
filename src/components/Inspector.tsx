import {
  ArrowDownLeft,
  ArrowLeft,
  Check,
  ChevronRight,
  ShieldAlert,
  Copy,
  MoreHorizontal,
  Play,
  Plus,
  Star,
  Trash2,
} from "lucide-react";
import { getHarnessReadiness } from "../lib/harnessReadiness";
import { isResourceKind } from "../types/graph";
import { TestStepButton } from "./inspector/TestStepButton";
import { getNodeDescription, getNodeGuide } from "../i18n";

import { NodeIcon } from "./nodes/LoorsNode";
import { getPortLabel } from "./nodePorts";

import { VarInserter, WorkspaceField } from "./inspector/helpers";

import { useInspectorState } from "./inspector/useInspectorState";
import { buildNodeView, type InspectorCtx } from "./inspector/nodeView";
import { WorkspaceSection } from "./inspector/sections/WorkspaceSection";
import { TaskInputSection } from "./inspector/sections/TaskInputSection";
import { TriggerSection } from "./inspector/sections/TriggerSection";
import { LocalModelSection } from "./inspector/sections/LocalModelSection";
import { SkillSection } from "./inspector/sections/SkillSection";
import { McpServerSection } from "./inspector/sections/McpServerSection";
import { AgentSection } from "./inspector/sections/AgentSection";
import { ShellSection } from "./inspector/sections/ShellSection";
import { ConditionSection } from "./inspector/sections/ConditionSection";
import { LoopGuardSection } from "./inspector/sections/LoopGuardSection";
import { GitCheckpointSection } from "./inspector/sections/GitCheckpointSection";
import { ContextCompactorSection } from "./inspector/sections/ContextCompactorSection";
import { HumanGateSection } from "./inspector/sections/HumanGateSection";
import { KnowledgeRagSection } from "./inspector/sections/KnowledgeRagSection";
import { MemoryFileSection } from "./inspector/sections/MemoryFileSection";
import { LlmJudgeSection } from "./inspector/sections/LlmJudgeSection";
import { LlmDispatcherSection } from "./inspector/sections/LlmDispatcherSection";
import { EmailSection } from "./inspector/sections/EmailSection";
import { DatabaseSection } from "./inspector/sections/DatabaseSection";
import { HttpRequestSection } from "./inspector/sections/HttpRequestSection";
import { SwarmSection } from "./inspector/sections/SwarmSection";
import { ParallelFanoutSection } from "./inspector/sections/ParallelFanoutSection";
import { SubgraphSection } from "./inspector/sections/SubgraphSection";
import { CustomSection } from "./inspector/sections/CustomSection";
import { NotifySection } from "./inspector/sections/NotifySection";
import { AccountOptions } from "./inspector/AccountOptions";
import { ForEachSection } from "./inspector/sections/ForEachSection";
import { CloudFileSection } from "./inspector/sections/CloudFileSection";
import { ExcelRowsSection } from "./inspector/sections/ExcelRowsSection";
import { CompareDocumentsSection } from "./inspector/sections/CompareDocumentsSection";
import { DataTransformSection } from "./inspector/sections/DataTransformSection";
import { ParallelMapSection } from "./inspector/sections/ParallelMapSection";
import { SelectSection } from "./inspector/sections/SelectSection";
import { ResearchStateSection } from "./inspector/sections/ResearchStateSection";
import { KnowledgeIngestSection } from "./inspector/sections/KnowledgeIngestSection";
import { KernelSection } from "./inspector/sections/KernelSection";
import { VerifierSection } from "./inspector/sections/VerifierSection";
import { JsonValidatorSection } from "./inspector/sections/JsonValidatorSection";
import { OutputSection } from "./inspector/sections/OutputSection";

export function Inspector({ onStartHarness, onShowConsole, onHighlightEdge }: {
  onStartHarness: () => void;
  onShowConsole: () => void;
  onHighlightEdge: (edgeId: string | null) => void;
}) {
  const state = useInspectorState({ onStartHarness, onShowConsole, onHighlightEdge });
  const { locale, workflowName, runStatus, L, nodes, edges, updateNodeConfig, node, taskNode, modelNode, jumpToNode, renderModelSelect, connect, deleteNode, duplicateNode, executionResult, navigation, setNavigation, setSelectedNodeId, updateNodeTitle } = state;
  if (!node) {
    if (!nodes.length) {
      return (
        <div className="loors-inspector harness-overview">
          <div className="harness-overview-head">
            <h2>{L("Start a workflow", "Empieza un flujo de trabajo")}</h2>
            <p>{L("Give an agent a task you can run again.", "Dale al agente una tarea que puedas volver a ejecutar.")}</p>
          </div>
          <div className="harness-overview-flow">
            <span>{L("Task", "Tarea")}</span><ChevronRight size={12} />
            <span>{L("Agent", "Agente")}</span><ChevronRight size={12} />
            <span>{L("Output", "Salida")}</span>
          </div>
          <button type="button" className="btn-primary harness-overview-action" onClick={onStartHarness}>
            <Plus size={14} /> {L("Create a starter workflow", "Crear un flujo de trabajo básico")}
          </button>
        </div>
      );
    }

    const readiness = getHarnessReadiness(nodes, edges, locale);
    const { hasProject, hasTask, modelIssueNode, otherIssue } = readiness;
    const otherIssueNode = nodes.find((item) => item.id === otherIssue?.nodeId);
    const project = String(taskNode?.data.config.workspace ?? "").trim();
    const running = runStatus === "running";
    const hasRun = runStatus !== "idle";
    const steps = [
      ...(taskNode ? [hasProject, hasTask] : []),
      ...(modelNode || modelIssueNode ? [!modelIssueNode] : []),
    ];
    const doneCount = steps.filter(Boolean).length;
    const stepMark = (done: boolean, index: number) => (
      <span className={`setup-step-mark ${done ? "is-done" : ""}`} aria-hidden="true">
        {done ? <Check size={12} strokeWidth={2.6} /> : index}
      </span>
    );
    let stepIndex = 0;

    return (
      <div className="loors-inspector harness-overview">
        <div className="harness-overview-head">
          <div className="harness-overview-title">
            <h2 title={workflowName}>{workflowName}</h2>
            <span className="harness-overview-status" data-state={running ? "running" : readiness.ready ? "ready" : "blocked"}>
              {running ? L("Running", "En ejecución") : readiness.ready ? L("Ready to run", "Listo para ejecutar") : L("Setup needed", "Por configurar")}
            </span>
          </div>
          {steps.length > 0 && (
            <div className="setup-progress" aria-label={L(`${doneCount} of ${steps.length} steps done`, `${doneCount} de ${steps.length} pasos listos`)}>
              <div className="setup-progress-track">
                <span style={{ width: `${(doneCount / steps.length) * 100}%` }} />
              </div>
              <small>{L(`${doneCount} of ${steps.length} ready`, `${doneCount} de ${steps.length} listos`)}</small>
            </div>
          )}
        </div>

        <ol className="setup-checklist">
          {taskNode && (
            <li className={`setup-step ${hasProject ? "is-done" : ""}`}>
              {stepMark(hasProject, ++stepIndex)}
              <div className="setup-step-body">
                <WorkspaceField
                  label={L("Project folder", "Carpeta del proyecto")}
                  value={project === "." ? "" : project}
                  placeholder={L("Folder the agent works in", "Carpeta en la que trabaja el agente")}
                  onChange={(val) => updateNodeConfig(taskNode.id, { workspace: val })}
                />
              </div>
            </li>
          )}
          {taskNode && (
            <li className={`setup-step ${hasTask ? "is-done" : ""}`}>
              {stepMark(hasTask, ++stepIndex)}
              <div className="setup-step-body">
                <label className="field">
                  <span>{L("What should the agent do?", "¿Qué debe hacer el agente?")}</span>
                  <textarea
                    rows={4}
                    placeholder={L("Fix the failing tests and make sure the build passes", "Arregla los tests que fallan y comprueba que el build pasa")}
                    value={String(taskNode.data.config.prompt ?? "")}
                    onChange={(e) => updateNodeConfig(taskNode.id, { prompt: e.target.value })}
                  />
                </label>
              </div>
            </li>
          )}
          {(modelNode || modelIssueNode) && (
            <li className={`setup-step ${modelIssueNode ? "" : "is-done"}`}>
              {stepMark(!modelIssueNode, ++stepIndex)}
              <div className="setup-step-body">
                <div className="field">
                  <span>{L("Model", "Modelo")}</span>
                  {modelIssueNode && modelIssueNode.data.kind !== "local_model" ? (
                    <button type="button" className="btn-secondary" onClick={() => jumpToNode(modelIssueNode)}>
                      {L(`Connect a model to “${modelIssueNode.data.title}”`, `Conecta un modelo a «${modelIssueNode.data.title}»`)}
                      <ChevronRight size={14} />
                    </button>
                  ) : modelNode ? (
                    <div className="u-row-6">{renderModelSelect(modelNode, L("Model", "Modelo"))}</div>
                  ) : null}
                </div>
              </div>
            </li>
          )}
        </ol>

        {otherIssue && (
          <div className="setup-issue" role="status">
            <ShieldAlert size={16} aria-hidden="true" />
            <span>{otherIssue.message}</span>
            {otherIssueNode && (
              <button type="button" className="harness-overview-link" onClick={() => jumpToNode(otherIssueNode)}>
                {L("Review", "Revisar")} <ChevronRight size={14} />
              </button>
            )}
          </div>
        )}

        {running && (
          <button type="button" className="btn-secondary harness-overview-action" onClick={onShowConsole}>
            <Play size={14} /> {L("Open console", "Abrir consola")}
          </button>
        )}
        {hasRun && !running && (
          <button type="button" className="harness-overview-link" onClick={onShowConsole}>
            {L("View last run", "Ver última ejecución")}
          </button>
        )}
        <button type="button" className="harness-overview-link" onClick={onStartHarness}>
          <Plus size={14} /> {L("New workflow", "Nuevo flujo de trabajo")}
        </button>
      </div>
    );
  }

  const view = buildNodeView(state, node);
  const ctx: InspectorCtx = { ...state, ...view, node };
  const { cfg, blueprint, createsTable, createsDocument, readsDocument, typeLabel, nodeTitle, requiresModel, modelEdge, connectedModel, previousNode, displayTitle, renderConnection, renderPorts, flowInputs, configuredResources, availableResources, consumers, outputs, hasBranches, branches, valuePort, selectedPort, addModel, canConvertCustom, handleConvertToCustom } = view;
  return (
    <div className="loors-inspector">
      <div className="inspector-head">
        <div className="inspector-identity">
          <span className="inspector-node-icon" style={{ color: blueprint.accent }}><NodeIcon kind={node.data.kind} /></span>
          <div>
            <input className="inspector-name" type="text" aria-label={L("Node name", "Nombre del nodo")}
              value={nodeTitle} onChange={(event) => updateNodeTitle(node.id, event.target.value)} />
            <span>{typeLabel}</span>
          </div>
        </div>
        <div className="inspector-head-actions">
          {!isResourceKind(node.data.kind) && (
            <button type="button" className="btn-secondary"
              title={L("Reuses previous outputs", "Reutiliza salidas previas")}
              onClick={() => window.dispatchEvent(new CustomEvent("loors:run-workflow", {
                detail: { startNodeId: node.id },
              }))}>
              <Play size={14} /> {L("Run from here", "Ejecutar desde aquí")}
            </button>
          )}
          <TestStepButton key={`test-${node.id}`} nodeId={node.id} kind={node.data.kind} />
          <details key={node.id} className="inspector-node-actions">
            <summary className="icon-btn" title={L("Node actions", "Acciones del nodo")} aria-label={L("Node actions", "Acciones del nodo")}>
              <MoreHorizontal size={16} />
            </summary>
            <div className="inspector-node-menu" onClick={(event) => {
              if (event.target instanceof Element && event.target.closest("button")) {
                event.currentTarget.closest("details")?.removeAttribute("open");
              }
            }}>
              {canConvertCustom && (
                <button type="button" onClick={handleConvertToCustom}>
                  <Star size={14} /> {L("Save as reusable node", "Guardar como nodo reutilizable")}
                </button>
              )}
              <button type="button" onClick={() => duplicateNode(node.id)}>
                <Copy size={14} /> {L("Duplicate", "Duplicar")}
              </button>
              <button type="button" className="danger" onClick={() => deleteNode(node.id)}>
                <Trash2 size={14} /> {L("Delete node", "Eliminar nodo")}
              </button>
            </div>
          </details>
        </div>
      </div>

      <div className="inspector-body">
        <button type="button" className="harness-overview-link" onClick={() => setSelectedNodeId(null)}>
          <ArrowDownLeft size={14} /> {L("Workflow overview", "Resumen del flujo de trabajo")}
        </button>
        {previousNode && (
          <button type="button" className="harness-overview-link" onClick={() => {
            setNavigation({ current: previousNode.id, previous: navigation?.previous.slice(0, -1) ?? [] });
            jumpToNode(previousNode);
          }}>
            <ArrowLeft size={14} /> {L("Back to", "Volver a")} {displayTitle(previousNode)}
          </button>
        )}
        {requiresModel && (
          <div className="inspector-model-link" data-missing={!connectedModel}>
            <span>{L("Model", "Modelo")}</span>
            {connectedModel && modelEdge ? renderConnection(connectedModel, modelEdge.id, true) : (
              <>
                <strong>{L("Connect a model", "Falta conectar un modelo")}</strong>
                {nodes.some((item) => item.data.kind === "local_model") && (
                  <select aria-label={L("Connect an existing model", "Conectar un modelo existente")} value="" onChange={(event) => {
                    if (event.target.value) connect({
                      source: event.target.value, sourceHandle: "model_ref",
                      target: node.id, targetHandle: "model_ref",
                    });
                  }}>
                    <option value="" disabled>{L("Choose an existing model…", "Elegir un modelo existente…")}</option>
                    {nodes.filter((item) => item.data.kind === "local_model").map((model) => (
                      <option key={model.id} value={model.id}>{model.data.title} · {String(model.data.config.modelPath ?? "").split(/[\\/]/).pop() || L("Unconfigured", "Sin configurar")}</option>
                    ))}
                  </select>
                )}
                <button type="button" className="btn-secondary" onClick={addModel}>
                  <Plus size={14} /> {L("Add model", "Añadir modelo")}
                </button>
              </>
            )}
          </div>
        )}
        {renderPorts(L("Resources", "Recursos"), "input", configuredResources)}
        {availableResources.length > 0 && (
          <details key={`available-resources-${node.id}`} className="inspector-disclosure">
            <summary>{L("Available resource ports", "Puertos de recursos disponibles")}</summary>
            {renderPorts(L("Resources", "Recursos"), "input", availableResources)}
          </details>
        )}

        {node.data.kind === "workspace" && <WorkspaceSection ctx={ctx} />}

        {node.data.kind === "task_input" && <TaskInputSection ctx={ctx} />}

        {node.data.kind === "trigger" && <TriggerSection ctx={ctx} />}

        {node.data.kind === "local_model" && <LocalModelSection ctx={ctx} />}

        {node.data.kind === "skill" && <SkillSection ctx={ctx} />}

        {node.data.kind === "mcp_server" && <McpServerSection ctx={ctx} />}

        {node.data.kind === "agent" && <AgentSection ctx={ctx} />}

        {node.data.kind === "shell" && <ShellSection ctx={ctx} />}

        {node.data.kind === "condition" && <ConditionSection ctx={ctx} />}

        {node.data.kind === "loop_guard" && <LoopGuardSection ctx={ctx} />}

        {node.data.kind === "git_checkpoint" && <GitCheckpointSection ctx={ctx} />}

        {node.data.kind === "context_compactor" && <ContextCompactorSection ctx={ctx} />}

        {node.data.kind === "human_gate" && <HumanGateSection ctx={ctx} />}

        {node.data.kind === "knowledge_rag" && <KnowledgeRagSection ctx={ctx} />}

        {node.data.kind === "memory_file" && <MemoryFileSection ctx={ctx} />}

        {node.data.kind === "llm_judge" && <LlmJudgeSection ctx={ctx} />}

        {node.data.kind === "llm_dispatcher" && <LlmDispatcherSection ctx={ctx} />}

        {node.data.kind === "email" && <EmailSection ctx={ctx} />}

        {node.data.kind === "database" && <DatabaseSection ctx={ctx} />}

        {node.data.kind === "http_request" && <HttpRequestSection ctx={ctx} />}

        {node.data.kind === "swarm" && <SwarmSection ctx={ctx} />}

        {node.data.kind === "parallel_fanout" && <ParallelFanoutSection ctx={ctx} />}

        {node.data.kind === "subgraph" && <SubgraphSection ctx={ctx} />}

        {node.data.kind === "custom" && <CustomSection ctx={ctx} />}

        {node.data.kind === "notify" && <NotifySection ctx={ctx} />}
        <AccountOptions />

        {node.data.kind === "for_each" && <ForEachSection ctx={ctx} />}

        {node.data.kind === "excel_rows" && <ExcelRowsSection ctx={ctx} />}

        {node.data.kind === "cloud_file" && <CloudFileSection ctx={ctx} />}

        {(createsDocument || readsDocument) && (
          <>
            <label className="field">
              <span>{readsDocument ? L("Document path", "Ruta del documento") : L("Output path", "Ruta de salida")}</span>
              <input
                value={String(cfg.path ?? "")}
                placeholder={readsDocument ? "informe.docx" : String(blueprint.defaultConfig.path)}
                onChange={(e) => updateNodeConfig(node.id, { path: e.target.value })}
              />
            </label>
            {readsDocument && (
              <>
                <VarInserter onInsert={(path) => updateNodeConfig(node.id, { path })} />
                <div className="u-grid-2">
                  <label className="field">
                    <span>{L("Start page (0 = all)", "Página inicial (0 = todas)")}</span>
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
                    <span>{L("End page (0 = end)", "Página final (0 = fin)")}</span>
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
                  <span>{L("Render pages as images (PDF, for vision models)", "Renderizar páginas como imágenes (PDF, para modelos de visión)")}</span>
                  <input
                    type="checkbox"
                    checked={cfg.renderPages === true}
                    onChange={(e) => updateNodeConfig(node.id, { renderPages: e.target.checked })}
                  />
                  <small>{L("The output is a JSON list of image paths. Feed it to a For Each node and use {{item}} as the image of the next model node. Needs pdftoppm (poppler-utils).", "La salida es una lista JSON de rutas de imagen. Pásala a un nodo For Each y usa {{item}} como imagen del siguiente nodo de modelo. Necesita pdftoppm (poppler-utils).")}</small>
                </label>
                {cfg.renderPages === true && (
                  <div className="u-grid-2">
                    <label className="field">
                      <span>{L("Resolution (dpi, 50–300)", "Resolución (dpi, 50–300)")}</span>
                      <input
                        type="number"
                        min={50}
                        max={300}
                        value={Number(cfg.dpi ?? 150)}
                        onChange={(e) => updateNodeConfig(node.id, { dpi: Math.min(300, Math.max(50, Number(e.target.value))) })}
                      />
                    </label>
                    <label className="field">
                      <span>{L("Pages folder", "Carpeta de páginas")}</span>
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
                  <span>{L("JSON source", "Fuente JSON")}</span>
                  <textarea
                    rows={4}
                    value={String(cfg.sourceTemplate ?? "{{agent_output}}")}
                    onChange={(e) => updateNodeConfig(node.id, { sourceTemplate: e.target.value })}
                  />
                </label>
                <VarInserter onInsert={(sourceTemplate) => updateNodeConfig(node.id, { sourceTemplate })} />
                <details className="inspector-disclosure">
                  <summary>{L("Input example", "Ejemplo de entrada")}</summary>
                  <pre>{JSON.stringify(createsTable
                    ? [{ id: 42, title: L("Report", "Informe") }]
                    : { title: L("Report", "Informe"), sections: [{
                      heading: L("Results", "Resultados"),
                      paragraphs: [L("Summary of the period.", "Resumen del período.")],
                      table: { headers: [L("Metric", "Métrica"), L("Value", "Valor")], rows: [["Total", "42"]] },
                    }] }, null, 2)}</pre>
                </details>
              </>
            )}
            {createsTable && (
              <label className="field">
                <span>{L("Columns in order (one key per line)", "Columnas en orden (una clave por línea)")}</span>
                <textarea
                  rows={3}
                  placeholder={L("Blank uses all keys", "Vacío para usar todas las claves")}
                  value={String(cfg.columnKeys ?? "")}
                  onChange={(e) => updateNodeConfig(node.id, { columnKeys: e.target.value })}
                />
              </label>
            )}
            {node.data.kind === "create_csv" && (
              <label className="field">
                <span>{L("Separator", "Separador")}</span>
                <select
                  value={String(cfg.separator || ",")}
                  onChange={(e) => updateNodeConfig(node.id, { separator: e.target.value })}
                >
                  <option value=",">{L("Comma (,)", "Coma (,)")}</option>
                  <option value=";">{L("Semicolon (;), decimals with a comma", "Punto y coma (;), decimales con coma")}</option>
                </select>
                <small>{L("Excel in Spanish and most European languages opens the semicolon one in columns.", "Excel en español y en la mayoría de idiomas europeos abre en columnas el de punto y coma.")}</small>
              </label>
            )}
            {(node.data.kind === "create_word" || node.data.kind === "create_excel") && (
              <>
                <label className="field">
                  <span>{L("Template (.docx / .xlsx in the project folder)", "Plantilla (.docx / .xlsx en la carpeta del proyecto)")}</span>
                  <input
                    type="text"
                    placeholder="plantillas/factura.docx"
                    value={String(cfg.templatePath ?? "")}
                    onChange={(e) => updateNodeConfig(node.id, { templatePath: e.target.value })}
                  />
                  <small>{L("With a template, the JSON source must be an object whose values fill {{name}} placeholders. In Word, a table row with {{#each lines}} repeats per item ({{item.field}}, {{index}}). In Excel, {{total|number}} makes a number cell.", "Con plantilla, la fuente JSON debe ser un objeto cuyos valores rellenan los marcadores {{nombre}}. En Word, una fila con {{#each lineas}} se repite por elemento ({{item.campo}}, {{index}}). En Excel, {{total|number}} crea una celda numérica.")}</small>
                </label>
                <label className="field">
                  <span>{L("Allow missing values (leave them blank)", "Permitir valores que faltan (dejarlos en blanco)")}</span>
                  <input
                    type="checkbox"
                    checked={cfg.allowMissing === true}
                    onChange={(e) => updateNodeConfig(node.id, { allowMissing: e.target.checked })}
                  />
                </label>
              </>
            )}
          </>
        )}

        {node.data.kind === "compare_documents" && <CompareDocumentsSection ctx={ctx} />}

        {node.data.kind === "data_transform" && <DataTransformSection ctx={ctx} />}

        {node.data.kind === "parallel_map" && <ParallelMapSection ctx={ctx} />}

        {node.data.kind === "select" && <SelectSection ctx={ctx} />}

        {node.data.kind === "research_state" && <ResearchStateSection ctx={ctx} />}

        {node.data.kind === "knowledge_ingest" && <KnowledgeIngestSection ctx={ctx} />}

        {node.data.kind === "kernel" && <KernelSection ctx={ctx} />}

        {node.data.kind === "verifier" && <VerifierSection ctx={ctx} />}

        {node.data.kind === "json_validator" && <JsonValidatorSection ctx={ctx} />}

        {node.data.kind === "output" && <OutputSection ctx={ctx} />}
        {renderPorts(L("Used by", "Usado por"), "output", consumers)}
        {hasBranches && node.data.kind !== "llm_judge" && node.data.kind !== "llm_dispatcher" && node.data.kind !== "condition" && branches}
        {renderPorts(L("Inputs", "Entradas"), "input", flowInputs)}
        {!hasBranches && renderPorts(L("Outputs", "Salidas"), "output", outputs)}
        {executionResult && (
          <details key={`execution-${node.id}`} className="inspector-disclosure inspector-execution" open={node.data.kind === "data_transform" || createsDocument || readsDocument || undefined}>
            <summary>{L("Last execution", "Última ejecución")}</summary>
            <dl>
              <dt>{L("Status", "Estado")}</dt>
              <dd>{executionResult.status === "success" ? L("Step completed", "Paso completado")
                : executionResult.status === "paused" ? L("Limit reached", "Límite alcanzado")
                : L("Interrupted", "Interrumpido")}</dd>
              <dt>{L("Run", "Ejecución")}</dt><dd><code>{executionResult.run_id}</code></dd>
              <dt>{L("Iteration", "Iteración")}</dt><dd>{executionResult.iteration}</dd>
              <dt>{L("Step in run", "Paso en la ejecución")}</dt><dd>{executionResult.step}</dd>
              {selectedPort && <>
                <dt>{L("Selected output", "Salida elegida")}</dt>
                <dd>{getPortLabel(selectedPort, locale, node.data.kind)}</dd>
              </>}
            </dl>
            {valuePort && executionResult.value_preview !== null && (
              <div className="inspector-execution-value">
                <strong>{createsDocument ? L("Output path", "Ruta de salida")
                  : readsDocument ? L("Extracted text", "Texto extraído")
                  : node.data.kind === "data_transform" ? L("Transformed JSON", "JSON transformado")
                  : getPortLabel(valuePort, locale, node.data.kind)}</strong>
                <pre>{executionResult.value_preview || L("Empty value", "Valor vacío")}</pre>
                {executionResult.value_truncated && <small>{L("Preview shortened", "Vista previa recortada")}</small>}
              </div>
            )}
          </details>
        )}
        <details key={node.id} className="inspector-disclosure">
          <summary>{L("Node guide", "Guía del nodo")}</summary>
          <p>{getNodeDescription(node.data.kind, locale)}</p>
          <p>{getNodeGuide(node.data.kind, locale)}</p>
        </details>

      </div>
    </div>
  );
}
