import { invoke } from "../lib/bridge";

/** Runs a publishing command on a saved server; the desktop core holds its token. */
export const serverCall = <T,>(id: string, command: string, args: object = {}) =>
  invoke<T>("call_server", { id, command, args });
