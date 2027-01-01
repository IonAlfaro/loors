import { useState } from "react";
import { CloudUpload } from "lucide-react";
import { useI18n } from "../../i18n";
import { REMOTE_SERVERS_ENABLED } from "../../lib/experimentalFeatures";
import { PublishModal } from "../PublishModal";
import { SimulateButton } from "../SimulateButton";
import { tr } from "../../translations/translate.ts";

/** What to do with a proposal once it is on the canvas: simulate it, then leave it running. */
export function ProposalNextSteps() {
  const { locale } = useI18n();
  const [publishing, setPublishing] = useState(false);
  return (
    <div className="architect-patch-actions">
      <SimulateButton />
      {REMOTE_SERVERS_ENABLED && <>
      <button type="button" className="btn-secondary" onClick={() => setPublishing(true)}>
        <CloudUpload size={14} />
        <span>{tr(locale, "Publish")}</span>
      </button>
      {publishing && <PublishModal onClose={() => setPublishing(false)} />}
      </>}
    </div>
  );
}
