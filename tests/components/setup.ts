import { afterEach } from "vitest";
import { cleanup, configure } from "@testing-library/react";

afterEach(() => cleanup());

// A loaded machine takes longer than the default second to load a lazy part or end a transition.
configure({ asyncUtilTimeout: 10_000 });

// jsdom does not implement the modal <dialog> API that ModalBackdrop relies on.
const dialog = HTMLDialogElement.prototype;
if (!dialog.showModal) {
  dialog.showModal = function showModal(this: HTMLDialogElement) { this.setAttribute("open", ""); };
  dialog.close = function close(this: HTMLDialogElement) { this.removeAttribute("open"); };
}
