import { Redo2 } from "lucide-react";
import { Reveal } from "../../../lib/motion";
import { tr, type Locale } from "../../../translations/translate.ts";
import type { AgentSession, RewindResult } from "../../../types/graph";
import type { AgentWorkspaceCtx } from "../useAgentWorkspaceState";

/** After going back to a message: what was taken out can still be brought back. */
export function RewoundBar({ session, notes, locale, onBringBack }: {
  session: Pick<AgentSession, "rewound">;
  notes: Pick<RewindResult, "kept" | "commands"> | null;
  locale: Locale;
  onBringBack: () => void;
}) {
  const asked = session.rewound?.messages.filter((m) => m.role === "user").length ?? 0;
  const kept = notes?.kept ?? [];
  return (
    <Reveal open={asked > 0 || kept.length > 0} appear>
      <div className="agent-aux-card agent-rewound" role="status">
        {asked > 0 && (
          <div className="agent-aux-head">
            <span>{asked === 1 ? tr(locale, "You went back 1 message.") : tr(locale, "You went back {n} messages.", { n: asked })}{" "}
              <span className="muted">{tr(locale, "Until you send another, they can be brought back.")}</span></span>
            <button type="button" className="btn-secondary btn-xs" onClick={onBringBack}>
              <Redo2 size={13} /> {tr(locale, "Bring back")}
            </button>
          </div>
        )}
        {asked > 0 && notes && notes.commands > 0 && <p className="muted">{tr(locale, "What the agent's commands did is not undone.")}</p>}
        {kept.length > 0 && (
          <p className="muted">{tr(locale, "These files stay as they are, because they changed afterwards or could not be put back:")}{" "}
            {kept.map((file) => <code key={file.path} title={file.reason}>{file.path}</code>)}</p>
        )}
      </div>
    </Reveal>
  );
}

export function ComposerRewound({ ctx }: { ctx: AgentWorkspaceCtx }) {
  const { session, rewindNotes, isCurrentRunning, bringBack, locale } = ctx;
  if (isCurrentRunning) return null;
  const current = rewindNotes?.sessionId === session.id && rewindNotes.messages === session.messages.length;
  return <RewoundBar session={session} notes={current ? rewindNotes : null} locale={locale}
    onBringBack={() => void bringBack()} />;
}
