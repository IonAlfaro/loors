import { afterEach } from "vitest";
import { cleanup } from "@testing-library/react";

afterEach(() => cleanup());

// jsdom does not implement the modal <dialog> API that ModalBackdrop relies on.
const dialog = HTMLDialogElement.prototype;
if (!dialog.showModal) {
  dialog.showModal = function showModal(this: HTMLDialogElement) { this.setAttribute("open", ""); };
  dialog.close = function close(this: HTMLDialogElement) { this.removeAttribute("open"); };
}
