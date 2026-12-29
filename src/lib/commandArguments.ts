/**
 * The arguments written in one line, separated by spaces. One with spaces goes in double quotes,
 * whole (`"C:\My files"`) or after an equals sign (`--root="C:\My files"`); any other quote is
 * part of the text, so JSON can be written as it is. The engine reads them the same way
 * (`split_arguments` in `node_config.rs`).
 */
export function splitArguments(line: string): string[] {
  return [...line.matchAll(/(?:[^\s"=]*=)?"[^"]*"(?!\S)|\S+/g)]
    .map(([word]) => word.replace(/^([^\s"=]*=)?"([^"]*)"$/, "$1$2"));
}
