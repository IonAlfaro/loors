import { useEffect, useState } from "react";
import { invoke } from "../../../lib/bridge";
import type { ProviderUsage } from "./providerUsageMath";

export * from "./providerUsageMath";

/** The usage recorded for `providerId`, refreshed every `everyMs` while mounted. */
export function useProviderUsage(providerId: string | null, everyMs: number): ProviderUsage | undefined {
  const [usage, setUsage] = useState<ProviderUsage | undefined>(undefined);
  useEffect(() => {
    if (!providerId) {
      setUsage(undefined);
      return;
    }
    let alive = true;
    const load = () => {
      invoke<ProviderUsage[]>("get_provider_usage")
        .then((all) => {
          if (alive) setUsage(all.find((entry) => entry.providerId === providerId));
        })
        // The web panel has no such command: show nothing rather than an error.
        .catch(() => {
          if (alive) setUsage(undefined);
        });
    };
    load();
    const timer = window.setInterval(load, everyMs);
    return () => {
      alive = false;
      window.clearInterval(timer);
    };
  }, [providerId, everyMs]);
  return usage;
}
