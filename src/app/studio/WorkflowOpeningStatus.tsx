/** An inline progress indicator visible in the launcher, library or canvas as it opens. */

import { LoaderCircle } from "lucide-react";
import { tr, type Locale } from "../../translations/translate";

export function WorkflowOpeningStatus({ locale }: { locale: Locale }) {
  return <span className="workflow-opening-status" role="status">
    <LoaderCircle size={16} className="spin" aria-hidden="true" />
    {tr(locale, "Opening workflow…")}
  </span>;
}
