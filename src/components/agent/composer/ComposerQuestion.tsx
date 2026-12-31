/** A question of the agent, with its answers to press. */

import { MessageCircleQuestion, X } from "lucide-react";
import { Reveal } from "../../../lib/motion";
import type { AgentWorkspaceCtx } from "../useAgentWorkspaceState";
import { tr } from "../../../translations/translate.ts";

export function ComposerQuestion({ ctx }: { ctx: AgentWorkspaceCtx }) {
  const {
    locale,
    selectedQuestionOpts,
    setSelectedQuestionOpts,
    customQuestionAnswer,
    setCustomQuestionAnswer,
    session,
    pendingQuestion,
    answerQuestion,
  } = ctx;
  const custom = customQuestionAnswer.trim();
  const answers = [...selectedQuestionOpts, ...(custom ? [custom] : [])];
  const send = () => {
    if (pendingQuestion && answers.length) void answerQuestion(session.id, pendingQuestion, answers);
  };
  return (
    <Reveal open={Boolean(pendingQuestion)} appear>
      {pendingQuestion && (
        <div key={pendingQuestion.requestId} className="agent-aux-card is-asking" role="group" aria-label={pendingQuestion.question}>
          <div className="agent-aux-head">
            <MessageCircleQuestion size={16} className="u-accent-fg" aria-hidden="true" />
            <strong className="agent-question-text">{pendingQuestion.question}</strong>
            <button type="button" className="icon-btn" title={tr(locale, "Dismiss##question")} aria-label={tr(locale, "Dismiss##question")}
              onClick={() => void answerQuestion(session.id, pendingQuestion, [])}>
              <X size={14} />
            </button>
          </div>
          {pendingQuestion.options.length > 0 && (
            <div className="agent-question-options">
              {pendingQuestion.options.map((opt) => {
                const selected = selectedQuestionOpts.includes(opt);
                return (
                  <button
                    key={opt}
                    type="button"
                    aria-pressed={pendingQuestion.allowMultiple ? selected : undefined}
                    className={selected ? "btn-primary btn-xs" : "btn-secondary btn-xs"}
                    onClick={() => {
                      if (!pendingQuestion.allowMultiple) {
                        void answerQuestion(session.id, pendingQuestion, [opt]);
                      } else {
                        setSelectedQuestionOpts((prev) => prev.includes(opt) ? prev.filter((x) => x !== opt) : [...prev, opt]);
                      }
                    }}
                  >
                    {opt}
                  </button>
                );
              })}
            </div>
          )}
          <div className="u-row-6">
            <input
              type="text"
              className="agent-question-input"
              aria-label={tr(locale, "Another answer")}
              placeholder={tr(locale, "Or type another answer…")}
              value={customQuestionAnswer}
              onChange={(e) => setCustomQuestionAnswer(e.target.value)}
              onKeyDown={(e) => { if (e.key === "Enter" && !e.nativeEvent.isComposing) send(); }}
            />
            <button type="button" className="btn-primary btn-xs" disabled={!answers.length} onClick={send}>
              {tr(locale, "Send")}
            </button>
          </div>
        </div>
      )}
    </Reveal>
  );
}
