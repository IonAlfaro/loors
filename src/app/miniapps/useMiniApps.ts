/** The miniapps published on the current engine and the interface currently open. */

import { useEffect, useState } from "react";
import { invoke } from "../../lib/bridge";
import { useGraphStore } from "../../store/useGraphStore";
import { parseMiniApp, type MiniApp } from "./model";

export function useMiniApps() {
  const [apps, setApps] = useState<MiniApp[]>([]);
  const [loading, setLoading] = useState(true);
  const [designer, setDesigner] = useState<{ tabId: string; visible: boolean; nodeId?: string } | null>(null);
  const [active, setActive] = useState<MiniApp | null>(null);

  useEffect(() => {
    let alive = true;
    const refresh = () => void invoke<unknown[]>("list_miniapps")
      .then((listed) => {
        if (alive) setApps((current) => [
          ...listed.map(parseMiniApp).filter((app): app is MiniApp => app !== null)
            .filter(({ id }) => !current.some((app) => app.id === id)),
          ...current,
        ]);
      }).catch(() => {}).finally(() => {
        if (alive) setLoading(false);
      });
    refresh();
    window.addEventListener("workflow-apps-changed", refresh);
    return () => { alive = false; window.removeEventListener("workflow-apps-changed", refresh); };
  }, []);

  const save = async (app: MiniApp) => {
    await invoke("save_miniapp", { app });
    setApps((current) => current.some(({ id }) => id === app.id)
      ? current.map((previous) => previous.id === app.id ? app : previous)
      : [...current, app]);
  };

  const openDesigner = (nodeId?: string) => {
    const tabId = useGraphStore.getState().activeHarnessTabId;
    if (!tabId) return;
    setDesigner({ tabId, visible: true, nodeId });
  };
  const closeDesigner = () => setDesigner((current) => current && { ...current, visible: false });
  return { apps, loading, designer, openDesigner, closeDesigner, active, setActive, save };
}

export type MiniApps = ReturnType<typeof useMiniApps>;
