// The workflows offered in the template picker.

import type { MiniAppPreset } from "./miniAppPresets.ts";
import type { LoorsFlowEdge, LoorsFlowNode } from "../types/graph.ts";
import { novelist } from "./novelist.ts";
import { priceTracker } from "./priceTracker.ts";
import { softwareBuilder } from "./softwareBuilder.ts";
import { writingWorkshop } from "./writingWorkshop.ts";
import { cvStudio } from "./cvStudio.ts";

type TemplateCopy = { title: string; input: string; output: string };

export interface HarnessTemplate {
  id: string;
  copy: { en: TemplateCopy; es: TemplateCopy };
  nodes: LoorsFlowNode[];
  edges: LoorsFlowEdge[];
  miniApp?: MiniAppPreset;
}

export const HARNESS_TEMPLATES: HarnessTemplate[] = [softwareBuilder, novelist, writingWorkshop, cvStudio, priceTracker];
