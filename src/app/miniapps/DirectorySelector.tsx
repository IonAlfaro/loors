/** Selects the workspace for a connected workflow input. */
import { FolderOpen } from "lucide-react";
import type { Translate } from "../../translations/translate";

export function DirectorySelector({ path, required, choose, L }: {
  path: string;
  required: boolean;
  choose: () => void;
  L: Translate;
}) {
  return <div className="miniapp-directory">
    <span className="miniapp-directory-icon"><FolderOpen size={18} aria-hidden="true" /></span>
    <span className="miniapp-directory-path" title={path}>
      {path || L(required ? "Choose a directory to continue." : "No directory selected")}
    </span>
    <button type="button" className="btn-secondary" onClick={choose}>
      <FolderOpen size={15} aria-hidden="true" />{L("Choose directory")}
    </button>
  </div>;
}
