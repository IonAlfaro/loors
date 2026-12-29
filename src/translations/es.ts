import { agent } from "./es/agent.ts";
import { common } from "./es/common.ts";
import { models } from "./es/models.ts";
import { settings } from "./es/settings.ts";
import { studio } from "./es/studio.ts";
import { workflowNodes } from "./es/workflowNodes.ts";

export const es = { ...agent, ...common, ...models, ...settings, ...studio, ...workflowNodes };

/** Every text the interface can show, in English. */
export type Text = keyof typeof es;
