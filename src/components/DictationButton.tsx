import { useEffect, useRef, type RefObject } from "react";
import { Download, LoaderCircle, Mic, Square, X } from "lucide-react";
import { useI18n } from "../i18n";
import { tr } from "../translations/translate.ts";
import { insertDictation } from "../lib/speechAudio";
import { useDictation, type DictationProblem, type SpeechStatus } from "../lib/useDictation";
import { useGraphStore } from "../store/useGraphStore";
import { isDownloadInFlight } from "../types/graph";

interface Props {
  /** The look of the other buttons in the same bar. */
  buttonClass: string;
  inputRef: RefObject<HTMLTextAreaElement | null>;
  /** `place` puts what was said into the current text: at the caret, or at the end. */
  onDictated: (place: (value: string) => string) => void;
}

function clock(seconds: number): string {
  return `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}`;
}

/** The microphone of a chat: press, speak, press again, and what was said is in the text box. */
export function DictationButton({ buttonClass, inputRef, onDictated }: Props) {
  const { t, locale } = useI18n();
  const rootRef = useRef<HTMLDivElement>(null);
  // A text box nobody has been in reports its caret at the start.
  const visited = useRef<EventTarget | null>(null);
  useEffect(() => {
    visited.current = document.activeElement;
    const onFocus = (event: FocusEvent) => {
      if (event.target === inputRef.current) visited.current = event.target;
    };
    document.addEventListener("focusin", onFocus);
    return () => document.removeEventListener("focusin", onFocus);
  }, [inputRef]);
  const { phase, seconds, levels, problem, setup, start, stop, discard, dismiss } = useDictation((text) => {
    const box = inputRef.current;
    onDictated((value) => {
      const [from, to] = box && visited.current === box && box.value === value ? [box.selectionStart, box.selectionEnd] : [value.length, value.length];
      const placed = insertDictation(value, from, to, text);
      requestAnimationFrame(() => {
        if (box?.value !== placed.value) return;
        box.focus();
        box.setSelectionRange(placed.caret, placed.caret);
      });
      return placed.value;
    });
  });

  const noteOpen = problem !== null || setup !== null;
  useEffect(() => {
    if (!noteOpen) return;
    const onDown = (event: MouseEvent) => {
      if (!rootRef.current?.contains(event.target as Node)) dismiss();
    };
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") dismiss();
    };
    document.addEventListener("mousedown", onDown);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("mousedown", onDown);
      document.removeEventListener("keydown", onKey);
    };
  }, [noteOpen, dismiss]);

  const busy = phase !== "idle";
  const label = t(phase === "recording" ? "dictation.stop" : phase === "transcribing" ? "dictation.transcribing" : "dictation.start");
  return (
    <div className="dictation" ref={rootRef}>
      {busy && (
        <>
          {phase === "recording" && (
            <>
              <span className="dictation-waveform" role="meter" aria-label={tr(locale, "Microphone audio level")}
                aria-valuemin={0} aria-valuemax={100} aria-valuenow={Math.round((levels[levels.length - 1] ?? 0) * 100)}>
                {Array.from({ length: 24 }, (_, index) => {
                  const level = levels[index - (24 - levels.length)] ?? 0;
                  return <span key={index} aria-hidden="true" data-active={level > 0.08}
                    style={{ height: `${3 + level * 17}px` }} />;
                })}
              </span>
              <span className="dictation-clock tabular-nums" role="timer">{clock(seconds)}</span>
            </>
          )}
          <button type="button" className={buttonClass} title={t("dictation.discard")} aria-label={t("dictation.discard")} onClick={discard}>
            <X size={14} />
          </button>
        </>
      )}
      <button
        type="button"
        className={`${buttonClass}${phase === "recording" ? " is-recording" : ""}`}
        title={label}
        aria-label={label}
        aria-busy={phase === "starting" || phase === "transcribing"}
        disabled={phase === "starting" || phase === "transcribing"}
        onClick={() => {
          if (phase === "recording") void stop();
          else if (noteOpen) dismiss();
          else void start();
        }}
      >
        {phase === "recording" ? <Square size={12} fill="currentColor" />
          : busy ? <LoaderCircle size={14} className="spin" />
            : <Mic size={14} />}
      </button>
      {!busy && problem && <ProblemNote problem={problem} />}
      {!busy && setup && <SetupNote status={setup} onLeave={dismiss} />}
    </div>
  );
}

function ProblemNote({ problem }: { problem: DictationProblem }) {
  const { t } = useI18n();
  return (
    <div className="dictation-note" role="alert">
      <p>{t(`dictation.problem.${problem.kind}`)}</p>
      {(problem.kind === "transcription" || problem.kind === "failed") && problem.detail && (
        <p className="dictation-note-detail">{problem.detail}</p>
      )}
    </div>
  );
}

/** Says what dictation still needs and gets it. */
function SetupNote({ status, onLeave }: { status: SpeechStatus; onLeave: () => void }) {
  const { t } = useI18n();
  const downloads = useGraphStore((s) => s.modelDownloads);
  const startModelDownload = useGraphStore((s) => s.startModelDownload);

  if (!status.runtimeInstalled) {
    return (
      <div className="dictation-note" role="dialog" aria-label={t("dictation.start")}>
        <p>{t("dictation.needsRuntime")}</p>
        <button type="button" className="btn-primary" onClick={() => {
          onLeave();
          window.dispatchEvent(new CustomEvent("loors:open-runtime-modal"));
        }}>
          {t("dictation.openRuntime")}
        </button>
      </div>
    );
  }
  if (status.modelInstalled) {
    return <div className="dictation-note" role="status"><p>{t("dictation.ready")}</p></div>;
  }

  const items = status.files.map((file) => downloads[`${status.repoId}::${file.filename}`]);
  const running = items.filter((item) => item && isDownloadInFlight(item.stage));
  const failed = items.find((item) => item?.stage === "error");
  const total = status.files.reduce((sum, file) => sum + file.sizeBytes, 0);
  const done = items.reduce((sum, item) => sum + (item?.downloaded_bytes ?? 0), 0);
  const percent = Math.min(100, Math.floor((done / total) * 100));
  const paused = running.length > 0 && running.every((item) => item.stage === "paused");
  return (
    <div className="dictation-note" role="dialog" aria-label={t("dictation.start")}>
      <p>{t("dictation.needsModel")}</p>
      {running.length > 0 ? (
        <>
          <div className="dl-progress-track">
            <div className="dl-progress-fill" style={{ width: `${Math.max(2, percent)}%` }} />
          </div>
          <p className="dictation-note-detail tabular-nums">
            {t(paused ? "dictation.paused" : "dictation.downloading")} {percent}%
          </p>
        </>
      ) : (
        <>
          {failed && <p className="dictation-note-detail" role="alert">{failed.message}</p>}
          <button type="button" className="btn-primary" onClick={() => {
            // In the order the backend gives: the audio encoder has to be on its way first.
            for (const file of status.files) {
              void startModelDownload(status.repoId, file.filename, file.sizeBytes, status.revision);
            }
          }}>
            <Download size={14} />
            {t("dictation.download")} ({(total / 1e9).toFixed(1)} GB)
          </button>
        </>
      )}
    </div>
  );
}
