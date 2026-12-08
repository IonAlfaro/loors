import { useState, type ReactNode } from "react";
import { useI18n } from "../../i18n";
import { useContextMenu } from "../ContextMenu";
import { ChevronDown, ChevronRight, Copy, FileCode2, FileText, Folder, FolderOpen, Pin } from "lucide-react";

export interface TreeNode {
  name: string;
  path: string;
  isDir: boolean;
  children: TreeNode[];
}

export function buildFileTree(paths: string[]): TreeNode[] {
  const root: TreeNode[] = [];
  const dirMap = new Map<string, TreeNode>();

  for (const raw of paths) {
    const clean = raw.replace(/\\/g, "/").replace(/^\/+/, "");
    if (!clean) continue;
    const parts = clean.split("/").filter(Boolean);
    let currentChildren = root;
    let accum = "";

    for (let i = 0; i < parts.length; i++) {
      const part = parts[i];
      accum = accum ? `${accum}/${part}` : part;
      const isDir = i < parts.length - 1;

      if (isDir) {
        let dirNode = dirMap.get(accum);
        if (!dirNode) {
          dirNode = { name: part, path: accum, isDir: true, children: [] };
          dirMap.set(accum, dirNode);
          currentChildren.push(dirNode);
        }
        currentChildren = dirNode.children;
      } else {
        currentChildren.push({
          name: part,
          path: raw,
          isDir: false,
          children: [],
        });
      }
    }
  }

  const sortNodes = (nodes: TreeNode[]) => {
    nodes.sort((a, b) => {
      if (a.isDir !== b.isDir) return a.isDir ? -1 : 1;
      return a.name.localeCompare(b.name, undefined, { sensitivity: "base" });
    });
    for (const n of nodes) {
      if (n.isDir) sortNodes(n.children);
    }
  };
  sortNodes(root);
  return root;
}

export function WorkspaceFileTree({
  files,
  pinnedFiles,
  filterActive,
  onOpenFile,
  onTogglePin,
}: {
  files: string[];
  pinnedFiles: string[];
  filterActive: boolean;
  onOpenFile: (relPath: string) => void;
  onTogglePin: (relPath: string) => void;
}) {
  const { locale } = useI18n();
  const contextMenu = useContextMenu();
  const [expandedDirs, setExpandedDirs] = useState<Record<string, boolean>>({});
  const tree = buildFileTree(files);

  const toggleDir = (dirPath: string) => {
    setExpandedDirs((prev) => ({ ...prev, [dirPath]: !prev[dirPath] }));
  };

  const renderNode = (node: TreeNode, depth: number): ReactNode => {
    if (node.isDir) {
      const isOpen = filterActive ? true : Boolean(expandedDirs[node.path]);
      return (
        <div key={`d:${node.path}`}>
          <div
            className="vsc-tree-row is-dir"
            style={{ paddingLeft: 8 + depth * 14 }}
            onClick={() => toggleDir(node.path)}
            title={node.path}
          >
            <span className="vsc-tree-chev">
              {isOpen ? <ChevronDown size={12} /> : <ChevronRight size={12} />}
            </span>
            <span className="vsc-tree-folder-icon">
              {isOpen ? <FolderOpen size={14} /> : <Folder size={14} />}
            </span>
            <span className="vsc-tree-name truncate-text">{node.name}</span>
          </div>
          {isOpen && (
            <div className="vsc-tree-children">
              {node.children.map((child) => renderNode(child, depth + 1))}
            </div>
          )}
        </div>
      );
    }

    const isPinned = pinnedFiles.includes(node.path);
    const isCode = /\.(ts|tsx|js|jsx|rs|py|go|cpp|c|h|cs|java|css|html|json|toml|yaml|yml|sh|ps1)$/i.test(
      node.name
    );
    return (
      <div
        key={`f:${node.path}`}
        className={`vsc-tree-row is-file ${isPinned ? "is-pinned" : ""}`}
        style={{ paddingLeft: 22 + depth * 14 }}
        onClick={() => onOpenFile(node.path)}
        onContextMenu={(event) => {
          const es = locale === "es";
          contextMenu.open(event, [
            { id: "open", icon: <FileText size={14} />, label: es ? "Abrir" : "Open", onSelect: () => onOpenFile(node.path) },
            {
              id: "pin", icon: <Pin size={14} />,
              label: isPinned ? (es ? "Desfijar del chat" : "Unpin from chat") : (es ? "Fijar al contexto del chat" : "Pin to chat context"),
              onSelect: () => onTogglePin(node.path),
            },
            {
              id: "copy", icon: <Copy size={14} />, label: es ? "Copiar ruta" : "Copy path",
              separatorBefore: true, onSelect: () => void navigator.clipboard?.writeText(node.path).catch(() => undefined),
            },
          ]);
        }}
        title={node.path}
      >
        <span className="vsc-tree-file-icon">
          {isCode ? <FileCode2 size={12} /> : <FileText size={12} />}
        </span>
        <span className="vsc-tree-name truncate-text">{node.name}</span>
        <button
          type="button"
          className={`vsc-tree-pin icon-btn ${isPinned ? "active" : ""}`}
          title={isPinned
            ? (locale === "es" ? "Desfijar del chat" : "Unpin from chat")
            : (locale === "es" ? "Fijar al contexto del chat" : "Pin to chat context")}
          aria-label={isPinned
            ? (locale === "es" ? "Desfijar del chat" : "Unpin from chat")
            : (locale === "es" ? "Fijar al contexto del chat" : "Pin to chat context")}
          onClick={(e) => {
            e.stopPropagation();
            onTogglePin(node.path);
          }}
        >
          <Pin size={12} />
        </button>
      </div>
    );
  };

  return <div className="vsc-tree-root">{tree.map((n) => renderNode(n, 0))}{contextMenu.menu}</div>;
}
