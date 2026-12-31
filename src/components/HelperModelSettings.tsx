import { useI18n } from "../i18n";
import { tr } from "../translations/translate.ts";
import {
  isAuxiliaryModel, isCloudModelPath, parseCloudModelPath, parseGgufMetadata, type CloudProviderConfig, type LocalModelFile,
} from "../types/graph";

type Props = {
  /** `undefined` is the conversation's own model. */
  value?: string;
  sessionModel: string;
  localModels: LocalModelFile[];
  cloudProviders: CloudProviderConfig[];
  hiddenModels: string[];
  disabled: boolean;
  onSave: (value?: string) => void;
};

function localName(path: string): string {
  const meta = parseGgufMetadata(path);
  return [meta.baseName, meta.quant].filter(Boolean).join(" · ");
}

/** The model for the side work of a conversation: its subagents and the review of its commands. */
export function HelperModelSettings({ value, sessionModel, localModels, cloudProviders, hiddenModels, disabled, onSave }: Props) {
  const { locale } = useI18n();
  // Only one local model is loaded at a time, so a local conversation has no use for another.
  const localSession = !!sessionModel && !isCloudModelPath(sessionModel);
  const offered = (path: string) => path !== sessionModel && (path === value || !hiddenModels.includes(path));
  const local = localSession ? [] : localModels.filter((file) => !isAuxiliaryModel(file) && offered(file.path));
  const clouds = cloudProviders
    .filter((provider) => provider.enabled)
    .map((provider) => ({
      provider,
      models: provider.models
        .map((model) => ({ model, path: `cloud::${provider.id}::${model}` }))
        .filter(({ path }) => offered(path)),
    }))
    .filter(({ models }) => models.length > 0);
  const listed = !value || local.some((file) => file.path === value)
    || clouds.some(({ models }) => models.some(({ path }) => path === value));
  return (
    <section className="cs-section">
      <label className="cs-row">
        <span className="cs-row-text">
          <span className="cs-row-title">{tr(locale, "Model for subagents and command reviews")}</span>
          <span className="cs-desc">{localSession
            ? tr(locale, "Only one local model runs at a time, so a conversation with a local model can only use one in the cloud here.")
            : tr(locale, "A local model does this side work without spending cloud usage.")}</span>
        </span>
      </label>
      <select className="cs-text" value={value ?? ""} disabled={disabled}
        aria-label={tr(locale, "Model for subagents and command reviews")}
        onChange={(event) => onSave(event.target.value || undefined)}>
        <option value="">{tr(locale, "Same as the conversation")}</option>
        {!listed && value && <option value={value}>{parseCloudModelPath(value)?.modelId ?? localName(value)}</option>}
        {local.length > 0 && (
          <optgroup label={tr(locale, "On this computer")}>
            {local.map((file) => <option key={file.path} value={file.path}>{localName(file.path)}</option>)}
          </optgroup>
        )}
        {clouds.map(({ provider, models }) => (
          <optgroup key={provider.id} label={provider.name}>
            {models.map(({ model, path }) => <option key={path} value={path}>{model}</option>)}
          </optgroup>
        ))}
      </select>
    </section>
  );
}
