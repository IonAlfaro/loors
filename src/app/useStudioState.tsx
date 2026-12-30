/** Everything the Studio knows, put together from one hook per subject. */

import { useStudioCore } from "./studio/studioCore";
import { useStudioHandlers } from "./studio/studioHandlers";
import { useStudioShell } from "./studio/studioShell";

export function useStudioState() {
  const l1 = useStudioCore();
  const l2 = useStudioHandlers({ ...l1 });
  const l3 = useStudioShell({ ...l1, ...l2 });
  return { ...l1, ...l2, ...l3 };
}

export type StudioState = ReturnType<typeof useStudioState>;
export type StudioCtx = StudioState;
