/** Whether the web panel has to ask for its access token. */

import { useEffect, useState } from "react";
import { checkHeadlessHealth } from "../../lib/bridge";

export function useWebAccess() {
  const [webAuthRequired, setWebAuthRequired] = useState(false);

  useEffect(() => {
    void checkHeadlessHealth().then((res) => {
      if (res.isHeadlessServer && res.authRequired && !res.authenticated) {
        setWebAuthRequired(true);
      }
    });
    const onAuthRequired = () => setWebAuthRequired(true);
    window.addEventListener("loors:auth-required", onAuthRequired);
    return () => window.removeEventListener("loors:auth-required", onAuthRequired);
  }, []);

  return { webAuthRequired, setWebAuthRequired };
}
