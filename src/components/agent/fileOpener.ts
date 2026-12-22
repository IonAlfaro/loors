import { createContext, useContext } from "react";

/** Opens a project file in the side panel. Null where there is no project, or no panel to open it in. */
export interface FileOpener {
  workspace: string;
  open: (path: string) => void;
}

export const FileOpenerContext = createContext<FileOpener | null>(null);
export const useFileOpener = () => useContext(FileOpenerContext);
