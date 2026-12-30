/** Chooses what to show first: the sign-in, the inbox or the Studio, by server and role. */

import { useEffect, useState } from "react";
import App from "../App";
import { WebAuthGate } from "./WebAuthGate";
import { OperatorInbox } from "./OperatorInbox";
import { RenderErrorBoundary } from "./RenderErrorBoundary";
import { checkHeadlessHealth, invoke, isTauriDesktop, setServerToken } from "../lib/bridge";

type View = "checking" | "login" | "inbox" | "studio";

// Roles that cannot run graphs get only the Inbox: the Studio would answer 403 to almost everything.
const INBOX_ONLY = new Set(["readonly", "approver", "operator"]);

export function PanelRoot() {
  const [view, setView] = useState<View>(isTauriDesktop() ? "studio" : "checking");

  useEffect(() => {
    if (isTauriDesktop()) return;
    let cancelled = false;
    void (async () => {
      const health = await checkHeadlessHealth();
      if (cancelled) return;
      if (health.isHeadlessServer && health.authRequired && !health.authenticated) return setView("login");
      if (!health.isHeadlessServer) return setView("studio");
      const who = await invoke<{ role?: string }>("whoami").catch(() => null);
      if (cancelled) return;
      setView(who?.role && INBOX_ONLY.has(who.role) ? "inbox" : "studio");
    })();
    return () => {
      cancelled = true;
    };
  }, []);

  if (view === "studio") return <RenderErrorBoundary><App /></RenderErrorBoundary>;
  if (view === "login") return <WebAuthGate onAuthenticated={() => window.location.reload()} />;
  if (view === "inbox") {
    return (
      <OperatorInbox
        embedded
        onClose={() => {}}
        onSignOut={() => {
          setServerToken("");
          window.location.reload();
        }}
      />
    );
  }
  return null;
}
