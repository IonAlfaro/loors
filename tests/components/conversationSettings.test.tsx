import { fireEvent, render, screen } from "@testing-library/react";
import { useState } from "react";
import { expect, test, vi } from "vitest";
import { FinalCheckSettings } from "../../src/components/FinalCheckSettings";
import { HelperModelSettings } from "../../src/components/HelperModelSettings";
import type { CloudProviderConfig, LocalModelFile } from "../../src/types/graph";

const LOCAL = "C:/models/Small-7B-Q4_K_M.gguf";
const file = (path: string) => ({ path, name: path.split("/").pop(), sizeBytes: 1 }) as unknown as LocalModelFile;
const provider = (id: string, models: string[], enabled = true) =>
  ({ id, name: id.toUpperCase(), models, enabled }) as unknown as CloudProviderConfig;

test("the check of finished work can be a command, and turning it off and on keeps it", () => {
  const saved = vi.fn();
  function Settings() {
    const [value, setValue] = useState<string>();
    return <FinalCheckSettings value={value} disabled={false} onAttempts={vi.fn()} onSave={(next) => { saved(next); setValue(next); }} />;
  }
  render(<Settings />);
  const command = () => screen.getByLabelText<HTMLInputElement>("Check command");
  fireEvent.blur(command());
  expect(saved).not.toHaveBeenCalled();
  fireEvent.change(command(), { target: { value: "  npm test  " } });
  fireEvent.blur(command());
  expect(saved).toHaveBeenLastCalledWith("npm test");
  fireEvent.click(screen.getByRole("switch"));
  expect(saved).toHaveBeenLastCalledWith("off");
  expect(screen.queryByLabelText("Check command")).toBeNull();
  fireEvent.click(screen.getByRole("switch"));
  expect(command().value).toBe("npm test");
  fireEvent.change(command(), { target: { value: "" } });
  fireEvent.blur(command());
  expect(saved).toHaveBeenLastCalledWith(undefined);
});

test("the attempts are saved only when there is more than one", () => {
  const onAttempts = vi.fn();
  render(<FinalCheckSettings disabled={false} onSave={vi.fn()} onAttempts={onAttempts} />);
  const attempts = screen.getByLabelText("If the check still fails at the end");
  fireEvent.change(attempts, { target: { value: "3" } });
  expect(onAttempts).toHaveBeenLastCalledWith(3);
  fireEvent.change(attempts, { target: { value: "1" } });
  expect(onAttempts).toHaveBeenLastCalledWith(undefined);
});

test("a conversation in the cloud can use a local helper, and a local one only the cloud", () => {
  const onSave = vi.fn();
  const settings = (sessionModel: string, value?: string) => (
    <HelperModelSettings value={value} sessionModel={sessionModel} localModels={[file(LOCAL)]} hiddenModels={["cloud::a::hidden"]}
      cloudProviders={[provider("a", ["big", "small", "hidden"]), provider("b", ["other"], false)]} disabled={false} onSave={onSave} />
  );
  const offered = () => screen.getAllByRole<HTMLOptionElement>("option").map((option) => option.value);
  const { rerender } = render(settings("cloud::a::big"));
  expect(offered()).toEqual(["", LOCAL, "cloud::a::small"]);
  fireEvent.change(screen.getByRole("combobox"), { target: { value: LOCAL } });
  expect(onSave).toHaveBeenLastCalledWith(LOCAL);
  rerender(settings("cloud::a::big", LOCAL));
  fireEvent.change(screen.getByRole("combobox"), { target: { value: "" } });
  expect(onSave).toHaveBeenLastCalledWith(undefined);

  rerender(settings(LOCAL));
  expect(offered()).toEqual(["", "cloud::a::big", "cloud::a::small"]);
  // A model that is no longer in the lists still shows as the one chosen.
  rerender(settings(LOCAL, "cloud::gone::model"));
  expect(screen.getByRole<HTMLSelectElement>("combobox").value).toBe("cloud::gone::model");
});
