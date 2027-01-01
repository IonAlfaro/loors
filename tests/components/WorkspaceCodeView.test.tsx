import { render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { WorkspaceCodeView } from "../../src/components/agent/WorkspaceCodeView";

describe("WorkspaceCodeView", () => {
  it("renders numbered lines and syntax highlighting", () => {
    const { container } = render(<WorkspaceCodeView path="src/example.ts" content={'const value = 1;\n\nreturn value;'} />);
    expect(screen.getByRole("region", { name: "src/example.ts" })).toBeTruthy();
    expect(container.querySelectorAll(".workspace-code-line")).toHaveLength(3);
    expect(container.querySelector(".hljs-keyword")).toBeTruthy();
    expect(container.querySelectorAll(".workspace-code-number")[2].textContent).toBe("3");
  });
});
