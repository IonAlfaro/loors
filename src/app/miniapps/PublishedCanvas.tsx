/** The same scrollable layout for previewing and running a miniapp. */
import type { ReactNode } from "react";

export function PublishedCanvas({ children }: { children: ReactNode }) {
  return <div className="miniapp-screen-body miniapp-published-canvas">{children}</div>;
}
