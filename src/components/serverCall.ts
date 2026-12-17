import { invoke } from "../lib/bridge";

/** Runs a publishing command on a saved server; the desktop core holds its token. */
export const serverCall = <T,>(id: string, command: string, args: object = {}) =>
  invoke<T>("call_server", { id, command, args });

/** The two refusals a publisher meets, in Spanish; the server answers in English. */
export function explainServerError(message: string, spanish: boolean): string {
  if (!spanish) return message;
  const missing = /This server is missing: (.*)$/.exec(message);
  if (missing) {
    const list = missing[1]
      .replace(/secret '/g, "el secreto '")
      .replace(/environment variable /g, "la variable de entorno ")
      .replace(/account '([^']*)' signed in/g, "autorizar la cuenta '$1'")
      .replace(/account '/g, "la cuenta '")
      .replace(/sub-workflow file /g, "el archivo de subflujo ")
      .replace(/folder (.*?) \(used by/g, "la carpeta $1 (la usa");
    return `A este servidor le falta: ${list}`;
  }
  const steps = /These steps run commands or write files on the server: (.*?)\. Publishing them/.exec(message);
  if (steps) {
    return `Estos pasos ejecutan comandos o escriben archivos en el servidor: ${steps[1]}. Para publicarlos hace falta permiso total (loors server enroll --role full --name …) o, para Run Command y Agent, aislamiento estricto en el servidor (LOORS_REQUIRE_ISOLATED_TOOLS=1).`;
  }
  return message;
}
