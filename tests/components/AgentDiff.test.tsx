import { fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { AgentDiff } from "../../src/components/AgentDiff";

const first = "diff --git a/src/one.ts b/src/one.ts\n--- a/src/one.ts\n+++ b/src/one.ts\n@@ -1 +1 @@\n-old\n+new";
const second = "diff --git a/src/two.ts b/src/two.ts\n--- a/src/two.ts\n+++ b/src/two.ts\n@@ -1 +1 @@\n-before\n+after";

describe("AgentDiff file selection", () => {
  it("opens only the selected file's diff when used in the workbench", () => {
    const onOpenFile = vi.fn();
    render(<AgentDiff diff={first + "\n" + second} locale="en" onOpenFile={onOpenFile} />);
    expect(screen.queryByText("after")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: /two\.ts/ }));
    expect(onOpenFile).toHaveBeenCalledWith("src/two.ts", second);
  });

  it("keeps the inline viewer for other uses", () => {
    render(<AgentDiff diff={first} locale="en" />);
    expect(screen.getByText("new")).toBeTruthy();
  });
});
