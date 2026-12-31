// The workflows offered in the template picker.

import type { LoorsFlowEdge, LoorsFlowNode } from "../types/graph.ts";
import { novelist } from "./novelist.ts";
import { priceTracker } from "./priceTracker.ts";
import { softwareBuilder } from "./softwareBuilder.ts";

type TemplateCopy = { title: string; input: string; output: string };

export interface HarnessTemplate {
  id: string;
  copy: { en: TemplateCopy; es: TemplateCopy };
  nodes: LoorsFlowNode[];
  edges: LoorsFlowEdge[];
}

export const HARNESS_TEMPLATES: HarnessTemplate[] = [softwareBuilder, novelist, priceTracker];
