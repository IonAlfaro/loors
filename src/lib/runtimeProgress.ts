import { tr, type Locale } from "../translations/translate.ts";
import type { RuntimeDownloadEvent } from "../types/graph";

/** What an installation of llama.cpp is doing, in the user's language. */
export function runtimeProgressText(locale: Locale, { stage, detail }: Pick<RuntimeDownloadEvent, "stage" | "detail">): string {
  switch (stage) {
    case "fetching_release":
      return tr(locale, "Looking for the latest official llama.cpp release for {backend}…", { backend: detail });
    case "downloading":
      return tr(locale, "Downloading {file}…", { file: detail });
    case "extracting":
      return tr(locale, "Extracting {file}…", { file: detail });
    case "done":
      return tr(locale, "llama.cpp {version} installed.", { version: detail });
  }
}
