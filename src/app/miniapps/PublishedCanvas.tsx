/** The same scrollable layout for previewing and running a miniapp. */
import type { ComponentPropsWithRef } from "react";

export function PublishedCanvas({ children, ref }: Pick<ComponentPropsWithRef<"div">, "children" | "ref">) {
  return <div ref={ref} className="miniapp-screen-body miniapp-published-canvas">{children}</div>;
}
