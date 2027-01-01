/** Opening progress shared by the editor and the workflow picker that launched it. */

import { create } from "zustand";

export const useWorkflowOpening = create<{ opening: boolean }>(() => ({ opening: false }));

/** Allow a paint before touching the graph, with a fallback for windows in the background. */
function afterPaint(): Promise<void> {
  return new Promise((resolve) => {
    let frame = 0;
    const finish = () => {
      window.clearTimeout(timeout);
      window.cancelAnimationFrame(frame);
      resolve();
    };
    const timeout = window.setTimeout(finish, 100);
    frame = window.requestAnimationFrame(() => { frame = window.requestAnimationFrame(finish); });
  });
}

export async function openWorkflowWithFeedback(open: () => void | Promise<void>): Promise<void> {
  if (useWorkflowOpening.getState().opening) return;
  useWorkflowOpening.setState({ opening: true });
  try {
    await afterPaint();
    await open();
    await afterPaint();
  } finally {
    useWorkflowOpening.setState({ opening: false });
  }
}
