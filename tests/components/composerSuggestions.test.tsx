import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { useState } from "react";
import { expect, test, vi } from "vitest";
import { AgentComposerInput } from "../../src/components/AgentComposerInput";
import { matchingCommands, suggestingAt } from "../../src/lib/composerSuggestions";
import type { AgentCommand } from "../../src/types/graph";

const command = (name: string, hint = ""): AgentCommand => ({ name, hint, description: `does ${name}`, source: "project" });

function Composer({ onSend }: { onSend: (text: string) => void }) {
  const [value, setValue] = useState("");
  return <AgentComposerInput value={value} placeholder="" label="Task" onChange={setValue} onFiles={vi.fn()} onSend={() => onSend(value)}
    loadCommands={async () => [command("preview"), command("review", "[branch]"), command("init")]}
    findFiles={async (query) => ["src\\app.ts", "src\\main.ts"].filter((file) => file.includes(query))} />;
}
const box = () => screen.getByLabelText<HTMLTextAreaElement>("Task", { selector: "textarea" });
const write = (text: string) => fireEvent.change(box(), { target: { value: text } });
const offered = () => screen.queryAllByRole("option").map((option) => option.querySelector("code")?.textContent);

test("only a command at the start or a file after @ has suggestions", () => {
  expect(suggestingAt("/re", 3)).toEqual({ kind: "command", query: "re", start: 0 });
  expect(suggestingAt("look at @src/a", 14)).toEqual({ kind: "file", query: "src/a", start: 8 });
  for (const text of ["/review main", "a /re", "me@mail.com", "plain"]) expect(suggestingAt(text, text.length)).toBeNull();
  expect(matchingCommands([command("preview"), command("review")], "RE").map((c) => c.name)).toEqual(["review", "preview"]);
});

test("a command is chosen with the keyboard, completed, and sent once it is whole", async () => {
  const onSend = vi.fn();
  render(<Composer onSend={onSend} />);
  write("/re");
  await waitFor(() => expect(offered()).toEqual(["/review [branch]", "/preview"]));
  fireEvent.keyDown(box(), { key: "ArrowDown" });
  fireEvent.keyDown(box(), { key: "ArrowUp" });
  fireEvent.keyDown(box(), { key: "Enter" });
  expect(onSend).not.toHaveBeenCalled();
  expect(box().value).toBe("/review ");
  expect(offered()).toEqual([]);

  write("/review");
  await waitFor(() => expect(offered().length).toBe(2));
  fireEvent.keyDown(box(), { key: "Enter" });
  expect(onSend).toHaveBeenCalledWith("/review");
});

test("a file goes where it was being written, and Escape puts the list away", async () => {
  const onSend = vi.fn();
  render(<Composer onSend={onSend} />);
  write("fix @main");
  await waitFor(() => expect(offered()).toEqual(["src/main.ts"]));
  fireEvent.keyDown(box(), { key: "Escape" });
  expect(offered()).toEqual([]);
  write("fix @app");
  await waitFor(() => expect(offered()).toEqual(["src/app.ts"]));
  fireEvent.mouseDown(screen.getByRole("option"));
  expect(box().value).toBe("fix @src/app.ts ");
  fireEvent.keyDown(box(), { key: "Enter" });
  expect(onSend).toHaveBeenCalledWith("fix @src/app.ts ");
});
