/** How a new workflow starts: described in words, from a template or empty. */

import { useEffect, useRef, useState } from "react";
import { ArrowRight, ChevronRight, LayoutTemplate, Sparkles, SquarePlus, X } from "lucide-react";
import { ModalBackdrop } from "./ModalBackdrop";
import { NodeIcon } from "./nodes/LoorsNode";
import { useI18n } from "../i18n";
import { HARNESS_TEMPLATES, type HarnessTemplate } from "../templates/harnesses";
import { isResourceKind } from "../types/graph";
import { translator } from "../translations/translate.ts";

interface NewHarnessLauncherProps {
  open: boolean;
  welcome: boolean;
  onClose: () => void;
  /** Build the harness from a plain-language description with the Workflow Designer. */
  onDescribe: (description: string) => void;
  onTemplate: (templateId: string, useDemo: boolean) => void;
  onBasic: () => void;
}

/** Steps of a template in reading order, for the small flow preview on each card. */
function templateSteps(template: HarnessTemplate) {
  return template.nodes
    .filter((node) => !isResourceKind(node.data.kind))
    .sort((a, b) => a.position.x - b.position.x || a.position.y - b.position.y)
    .slice(0, 5);
}

export function NewHarnessLauncher({ open, welcome, onClose, onDescribe, onTemplate, onBasic }: NewHarnessLauncherProps) {
  const { locale } = useI18n();
  const L = translator(locale);
  const invoiceDemo = HARNESS_TEMPLATES.find((template) => template.id === "invoice-batch-report" && template.demo);
  const [description, setDescription] = useState("");
  const [showAll, setShowAll] = useState(false);
  const describeRef = useRef<HTMLTextAreaElement>(null);
  const demoRef = useRef<HTMLButtonElement>(null);

  useEffect(() => {
    if (!open) return;
    setDescription("");
    setShowAll(false);
    const id = window.setTimeout(() => (demoRef.current ?? describeRef.current)?.focus(), 40);
    return () => window.clearTimeout(id);
  }, [open, welcome]);

  if (!open) return null;

  const listed = welcome && invoiceDemo ? HARNESS_TEMPLATES.filter((template) => template.id !== invoiceDemo.id) : HARNESS_TEMPLATES;

  const submitDescription = () => {
    const text = description.trim();
    if (text) onDescribe(text);
  };

  return (
    <ModalBackdrop label={L("New workflow")} onClose={onClose}>
      <div className="modal-card harness-launcher" onClick={(event) => event.stopPropagation()}>
        <header className="harness-launcher-head">
          <div>
            <h2>{L("New workflow")}</h2>
            <p>{L("Describe what you want, start from a template, or build it yourself.")}</p>
          </div>
          <button type="button" className="icon-btn" aria-label={L("Close")} onClick={onClose}>
            <X size={16} />
          </button>
        </header>

        {welcome && invoiceDemo && (
          <div className="harness-featured-demo">
            <div>
              <strong>{L("From invoices to Excel and PDF")}</strong>
              <p>{L("Reconcile two sample invoices and generate a spreadsheet and a report.")}</p>
            </div>
            <button ref={demoRef} type="button" className="harness-demo-action" onClick={() => onTemplate(invoiceDemo.id, true)}>
              {L("Try sample invoices")} <ArrowRight size={14} />
            </button>
          </div>
        )}

        <section className="harness-launcher-describe" aria-labelledby="launcher-describe-title">
          <div className="harness-launcher-section-title" id="launcher-describe-title">
            <Sparkles size={16} aria-hidden="true" />
            {L("Describe it")}
          </div>
          <div className="harness-launcher-prompt">
            <textarea
              ref={describeRef}
              rows={2}
              value={description}
              aria-label={L("Describe the workflow")}
              placeholder={L("Every night, run the tests, fix what fails and retry up to 3 times")}
              onChange={(event) => setDescription(event.target.value)}
              onKeyDown={(event) => {
                if (event.key === "Enter" && (event.ctrlKey || event.metaKey)) {
                  event.preventDefault();
                  submitDescription();
                }
              }}
            />
            <button type="button" className="btn-primary" disabled={!description.trim()} onClick={submitDescription}>
              {L("Build it")} <ArrowRight size={16} />
            </button>
          </div>
          <small className="harness-launcher-hint">{L("Ctrl + Enter to send")}</small>
        </section>

        <button type="button" className="harness-launcher-basic" onClick={onBasic}>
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
            {(showAll ? listed : listed.slice(0, 4)).map((template) => {
              const copy = template.copy[locale];
              return (
                <div key={template.id} className="harness-template-card">
                  <button
                    type="button"
                    className="harness-template-main"
                    onClick={() => onTemplate(template.id, false)}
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
                  {template.demo && (!welcome || template.id !== invoiceDemo?.id) && (
                    <button
                      type="button"
                      className="harness-template-demo"
                      onClick={() => onTemplate(template.id, true)}
                    >
                      {L("Try with sample data")}
                    </button>
                  )}
                </div>
              );
            })}
          </div>
          {listed.length > 4 && (
            <button type="button" className="harness-launcher-more" onClick={() => setShowAll((v) => !v)}>
              {showAll
                ? L("Show fewer templates")
                : L("Show all templates ({count})", { count: listed.length })}
            </button>
          )}
        </section>

      </div>
    </ModalBackdrop>
  );
}
