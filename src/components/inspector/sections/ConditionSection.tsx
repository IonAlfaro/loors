/** Inspector section of the condition node. */

import type { InspectorCtx } from "../nodeView";
import { getNodeTitle } from "../../../i18n";
import { DataPicker } from "../DataPicker";
import { tr } from "../../../translations/translate.ts";

const OPERATORS = ["==", "!=", ">", ">=", "<", "<=", "contains", "is empty", "is not empty"];
const DATA_CONDITION = /^\{\{([^{}]*)\}\}\s*(==|!=|>=|<=|>|<|contains|is not empty|is empty)?\s*([\s\S]*)$/;
const VARIABLES = ["exit_code", "stdout", "agent_output", "http_status", "http_response", "db_row_count", "email_from", "email_subject"];

export function ConditionSection({ ctx }: { ctx: InspectorCtx }) {
  const { locale, updateNodeConfig, cfg, branches, node, nodes } = ctx;
  const expression = String(cfg.expression ?? "");
  const [, data = "", operator = "==", value = ""] = DATA_CONDITION.exec(expression.trim()) ?? [];
  const listId = `condition-data-${node.id}`;
  // A picked reference names the step by its id; say which step that is.
  const [, ref = "", path = ""] = /^node:([^.]+)\.?(.*)$/.exec(data) ?? [];
  const source = nodes.find((item) => item.id === ref);
  const write = (nextData: string, nextOperator: string, nextValue: string) => {
    const name = nextData.replace(/[{}]/g, "");
    const tail = nextOperator.startsWith("is ") ? "" : ` ${nextValue}`;
    updateNodeConfig(node.id, { expression: `{{${name}}} ${nextOperator}${tail}` });
  };
  return (
    <>
      <div className="field">
        <span>{tr(locale, "Data")}</span>
        <input type="text" list={listId} placeholder="node:Extract.total" value={data} onChange={(e) => write(e.target.value, operator, value)} />
        {source && <small>{getNodeTitle(source.data, locale)}{path && ` › ${path}`}</small>}
        <datalist id={listId}>
          {nodes
            .filter((item) => item.id !== node.id)
            .map((item) => <option key={item.id} value={`node:${item.data.title}`} />)}
          {VARIABLES.map((name) => <option key={name} value={name} />)}
        </datalist>
        <select aria-label={tr(locale, "Operator")} value={operator} onChange={(e) => write(data, e.target.value, value)}>
          {OPERATORS.map((op) => <option key={op} value={op}>{op}</option>)}
        </select>
        {!operator.startsWith("is ") && (
          <input type="text" aria-label={tr(locale, "Value")} placeholder="1000" value={value} onChange={(e) => write(data, operator, e.target.value)} />
        )}
      </div>
      <DataPicker onPick={(name) => write(name, operator, value)} />
      <div className="field">
        <span>{tr(locale, "Condition expression")}</span>
        <input type="text" placeholder="exit_code == 0" value={expression} onChange={(e) => updateNodeConfig(node.id, { expression: e.target.value })} />
        <div className="tool-chips" style={{ marginTop: 4 }}>
          {["exit_code == 0", "exit_code != 0", "iteration < 5"].map((preset) => (
            <button key={preset} type="button" className={`btn-mini ${expression.trim() === preset ? "active-select" : ""}`} onClick={() => updateNodeConfig(node.id, { expression: preset })}>
              {preset}
            </button>
          ))}
        </div>
      </div>
      {branches}
    </>
  );
}
