import { useEffect, useState } from "react";
import { CONNECTED_ACCOUNTS_ENABLED } from "../../lib/experimentalFeatures";
import { invoke } from "../../lib/bridge";

/** Suggestions for every `connection` field of the Inspector. */
export function AccountOptions() {
  const [ids, setIds] = useState<string[]>([]);
  useEffect(() => {
    if (!CONNECTED_ACCOUNTS_ENABLED) return;
    invoke<{ id: string }[]>("list_connections")
      .then((list) => setIds(list.map((account) => account.id)))
      .catch(() => setIds([]));
  }, []);
  return (
    <datalist id="loors-accounts">
      {ids.map((id) => <option key={id} value={id} />)}
    </datalist>
  );
}
