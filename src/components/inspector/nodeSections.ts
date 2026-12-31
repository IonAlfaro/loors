/** The settings the inspector shows for each kind of node. */

import type { ComponentType } from "react";
import type { LoorsNodeKind } from "../../types/graph";
import type { InspectorCtx } from "./nodeView";
import { AgentSection } from "./sections/AgentSection";
import { CloudFileSection } from "./sections/CloudFileSection";
import { CompareDocumentsSection } from "./sections/CompareDocumentsSection";
import { ConditionSection } from "./sections/ConditionSection";
import { ContextCompactorSection } from "./sections/ContextCompactorSection";
import { CustomSection } from "./sections/CustomSection";
import { DataTransformSection } from "./sections/DataTransformSection";
import { DatabaseSection } from "./sections/DatabaseSection";
import { DocumentSection } from "./sections/DocumentSection";
import { EmailSection } from "./sections/EmailSection";
import { ExcelRowsSection } from "./sections/ExcelRowsSection";
import { ForEachSection } from "./sections/ForEachSection";
import { GitCheckpointSection } from "./sections/GitCheckpointSection";
import { HttpRequestSection } from "./sections/HttpRequestSection";
import { HumanGateSection } from "./sections/HumanGateSection";
import { JsonValidatorSection } from "./sections/JsonValidatorSection";
import { KernelSection } from "./sections/KernelSection";
import { KnowledgeIngestSection } from "./sections/KnowledgeIngestSection";
import { KnowledgeRagSection } from "./sections/KnowledgeRagSection";
import { LlmDispatcherSection } from "./sections/LlmDispatcherSection";
import { LlmJudgeSection } from "./sections/LlmJudgeSection";
import { LocalModelSection } from "./sections/LocalModelSection";
import { LoopGuardSection } from "./sections/LoopGuardSection";
import { McpServerSection } from "./sections/McpServerSection";
import { MemoryFileSection } from "./sections/MemoryFileSection";
import { NotifySection } from "./sections/NotifySection";
import { OutputSection } from "./sections/OutputSection";
import { ParallelFanoutSection } from "./sections/ParallelFanoutSection";
import { ParallelMapSection } from "./sections/ParallelMapSection";
import { ResearchStateSection } from "./sections/ResearchStateSection";
import { SelectSection } from "./sections/SelectSection";
import { ShellSection } from "./sections/ShellSection";
import { SkillSection } from "./sections/SkillSection";
import { SubgraphSection } from "./sections/SubgraphSection";
import { SwarmSection } from "./sections/SwarmSection";
import { TaskInputSection } from "./sections/TaskInputSection";
import { TriggerSection } from "./sections/TriggerSection";
import { VerifierSection } from "./sections/VerifierSection";
import { WorkspaceSection } from "./sections/WorkspaceSection";

export const NODE_SECTIONS: Record<LoorsNodeKind, ComponentType<{ ctx: InspectorCtx }>> = {
  workspace: WorkspaceSection,
  task_input: TaskInputSection,
  trigger: TriggerSection,
  local_model: LocalModelSection,
  skill: SkillSection,
  mcp_server: McpServerSection,
  agent: AgentSection,
  shell: ShellSection,
  condition: ConditionSection,
  loop_guard: LoopGuardSection,
  git_checkpoint: GitCheckpointSection,
  context_compactor: ContextCompactorSection,
  human_gate: HumanGateSection,
  knowledge_rag: KnowledgeRagSection,
  memory_file: MemoryFileSection,
  llm_judge: LlmJudgeSection,
  llm_dispatcher: LlmDispatcherSection,
  email: EmailSection,
  database: DatabaseSection,
  http_request: HttpRequestSection,
  swarm: SwarmSection,
  parallel_fanout: ParallelFanoutSection,
  subgraph: SubgraphSection,
  custom: CustomSection,
  notify: NotifySection,
  for_each: ForEachSection,
  excel_rows: ExcelRowsSection,
  cloud_file: CloudFileSection,
  compare_documents: CompareDocumentsSection,
  data_transform: DataTransformSection,
  parallel_map: ParallelMapSection,
  select: SelectSection,
  research_state: ResearchStateSection,
  knowledge_ingest: KnowledgeIngestSection,
  kernel: KernelSection,
  verifier: VerifierSection,
  json_validator: JsonValidatorSection,
  output: OutputSection,
  create_excel: DocumentSection,
  create_csv: DocumentSection,
  create_word: DocumentSection,
  create_pdf: DocumentSection,
  read_document: DocumentSection,
};
