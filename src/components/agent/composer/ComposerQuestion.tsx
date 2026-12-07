import { X } from "lucide-react";
import type { AgentWorkspaceCtx } from "../useAgentWorkspaceState";

export function ComposerQuestion({ ctx }: { ctx: AgentWorkspaceCtx }) {
  const {
    selectedQuestionOpts,
    setSelectedQuestionOpts,
    customQuestionAnswer,
    setCustomQuestionAnswer,
    session,
    pendingQuestion,
    answerQuestion,
  } = ctx;
  return (
    <>
            {pendingQuestion && (
              <div
                style={{
                  marginBottom: 8,
                  padding: "12px 14px",
                  borderRadius: 10,
                  background: "var(--bg-surface-1)",
                  border: "1px solid var(--accent)",
                  display: "flex",
                  flexDirection: "column",
                  gap: 8,
                }}
              >
                <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 8 }}>
                  <strong style={{ fontSize: 13 }}>{pendingQuestion.question}</strong>
                  <button
                    type="button"
                    className="icon-btn"
                    title="Dismiss"
                    onClick={() => {
                      void answerQuestion(session.id, pendingQuestion, []);
                    }}
                  >
                    <X size={14} />
                  </button>
                </div>
                <div style={{ display: "flex", flexWrap: "wrap", gap: 6 }}>
                  {pendingQuestion.options.map((opt) => {
                    const selected = selectedQuestionOpts.includes(opt);
                    return (
                      <button
                        key={opt}
                        type="button"
                        className={selected ? "btn-primary btn-xs" : "btn-secondary btn-xs"}
                        onClick={() => {
                          if (!pendingQuestion.allowMultiple) {
                            void answerQuestion(session.id, pendingQuestion, [opt]);
                          } else {
                            setSelectedQuestionOpts((prev) =>
                              prev.includes(opt) ? prev.filter((x) => x !== opt) : [...prev, opt]
                            );
                          }
                        }}
                      >
                        {opt}
                      </button>
                    );
                  })}
                </div>
                <div className="u-row-6">
                  <input
                    type="text"
                    placeholder="Or type a custom answer..."
                    value={customQuestionAnswer}
                    onChange={(e) => setCustomQuestionAnswer(e.target.value)}
                    onKeyDown={(e) => {
                      if (e.key === "Enter" && (customQuestionAnswer.trim() || selectedQuestionOpts.length > 0)) {
                        const answers = [
                          ...selectedQuestionOpts,
                          ...(customQuestionAnswer.trim() ? [customQuestionAnswer.trim()] : []),
                        ];
                        void answerQuestion(session.id, pendingQuestion, answers);
                      }
                    }}
                    style={{ flex: 1, fontSize: 12, padding: "5px 8px", borderRadius: 6, background: "var(--bg-surface-2)", border: "1px solid var(--border-subtle)", color: "var(--text-primary)" }}
                  />
                  <button
                    type="button"
                    className="btn-primary btn-xs"
                    disabled={selectedQuestionOpts.length === 0 && !customQuestionAnswer.trim()}
                    onClick={() => {
                      const answers = [
                        ...selectedQuestionOpts,
                        ...(customQuestionAnswer.trim() ? [customQuestionAnswer.trim()] : []),
                      ];
                      void answerQuestion(session.id, pendingQuestion, answers);
                    }}
                  >
                    Send
                  </button>
                </div>
              </div>
            )}
    </>
  );
}
