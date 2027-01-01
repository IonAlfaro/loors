/** How a new workflow starts: from a template or a basic graph. */

import { ChevronRight, LayoutTemplate, SquarePlus, X } from "lucide-react";
import { ModalBackdrop } from "./ModalBackdrop";
import { NodeIcon } from "./nodes/LoorsNode";
import { useI18n } from "../i18n";
import { HARNESS_TEMPLATES, type HarnessTemplate } from "../templates/harnesses";
import { isResourceKind } from "../types/graph";
import { translator } from "../translations/translate.ts";
import { useWorkflowOpening } from "../app/studio/workflowOpening";
import { WorkflowOpeningStatus } from "../app/studio/WorkflowOpeningStatus";

interface NewHarnessLauncherProps {
  open: boolean;
  onClose: () => void;
  onTemplate: (templateId: string) => void;
  onBasic: () => void;
}

/** Steps of a template in reading order, for the small flow preview on each card. */
function templateSteps(template: HarnessTemplate) {
  return template.nodes
    .filter((node) => !isResourceKind(node.data.kind))
    .sort((a, b) => a.position.x - b.position.x || a.position.y - b.position.y)
    .slice(0, 5);
}

export function NewHarnessLauncher({ open, onClose, onTemplate, onBasic }: NewHarnessLauncherProps) {
  const { locale } = useI18n();
  const L = translator(locale);
  const opening = useWorkflowOpening((state) => state.opening);
  if (!open) return null;

  return (
    <ModalBackdrop label={L("New workflow")} onClose={opening ? undefined : onClose}>
      <div className="modal-card harness-launcher" onClick={(event) => event.stopPropagation()}>
        <header className="harness-launcher-head">
          <div>
            <h2>{L("New workflow")}</h2>
            <p>{L("Start from a template or build your own workflow.")}</p>
          </div>
          <button type="button" className="icon-btn" aria-label={L("Close")} onClick={onClose} disabled={opening}>
            <X size={16} />
          </button>
        </header>
        {opening && <WorkflowOpeningStatus locale={locale} />}

        <button type="button" className="harness-launcher-basic" onClick={onBasic} disabled={opening}>
          <SquarePlus size={16} aria-hidden="true" />
          <span>
            <strong>{L("Basic workflow")}</strong>
            <small>{L("Task → Agent → Output, ready to edit")}</small>
          </span>
          <ChevronRight size={16} aria-hidden="true" />
        </button>


        <section aria-labelledby="launcher-templates-title">
          <div className="harness-launcher-section-title" id="launcher-templates-title">
            <LayoutTemplate size={16} aria-hidden="true" />
            {L("Start from a template")}
          </div>
          <div className="harness-launcher-templates">
            {HARNESS_TEMPLATES.map((template) => {
              const copy = template.copy[locale];
              return (
                <div key={template.id} className="harness-template-card">
                  <button
                    type="button"
                    className="harness-template-main"
                    disabled={opening}
                    onClick={() => onTemplate(template.id)}
                  >
                    <strong>{copy.title}</strong>
                    <span className="harness-template-flow" aria-hidden="true">
                      {templateSteps(template).map((node, index) => (
                        <span key={node.id} className="harness-template-step">
                          {index > 0 && <ChevronRight size={12} />}
                          <span className="harness-template-icon" title={node.data.title}>
                            <NodeIcon kind={node.data.kind} />
                          </span>
                        </span>
                      ))}
                    </span>
                    <small>{copy.output}</small>
                  </button>
                </div>
              );
            })}
          </div>
        </section>

      </div>
    </ModalBackdrop>
  );
}
