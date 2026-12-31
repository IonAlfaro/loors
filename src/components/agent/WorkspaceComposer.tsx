/** The bottom of a conversation: open questions, tasks and the message box. */

import type { AgentWorkspaceCtx } from "./useAgentWorkspaceState";
import { ComposerMeta } from "./composer/ComposerMeta";
import { ComposerInput } from "./composer/ComposerInput";
import { ComposerTodos } from "./composer/ComposerTodos";
import { ComposerArtifact } from "./composer/ComposerArtifact";
import { ComposerRewound } from "./composer/ComposerRewound";
import { ComposerWorkers } from "./composer/ComposerWorkers";
import { ComposerQuestion } from "./composer/ComposerQuestion";

export function WorkspaceComposer({ ctx }: { ctx: AgentWorkspaceCtx }) {
  return (
    <div className="composer-wrap">
      <div className="agent-composer-aux">
        <ComposerQuestion ctx={ctx} />
        <ComposerRewound ctx={ctx} />
        <ComposerArtifact ctx={ctx} />
        <ComposerWorkers ctx={ctx} />
        <ComposerTodos ctx={ctx} />
      </div>
      <div className="agent-composer-shell">
        <ComposerInput ctx={ctx} />
        <ComposerMeta ctx={ctx} />
      </div>
    </div>
  );
}
