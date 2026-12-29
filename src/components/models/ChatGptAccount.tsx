import { invoke } from "@tauri-apps/api/core";
import { ExternalLink, LogIn, LogOut } from "lucide-react";
import { useEffect, useState } from "react";
import { tr, type Locale } from "../../translations/translate.ts";

type ChatGptStatus = { signed_in: boolean; email: string; plan_usage: boolean };

/** Sign in with ChatGPT, in place of an API key: requests are paid with the user's plan. */
export function ChatGptAccount({ locale, onSignedIn }: { locale: Locale; onSignedIn: () => void }) {
  const [status, setStatus] = useState<ChatGptStatus | null>(null);
  const [busy, setBusy] = useState<"in" | "out" | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    invoke<ChatGptStatus>("chatgpt_status").then(setStatus).catch(() => setStatus(null));
  }, []);

  const signIn = async () => {
    setBusy("in");
    setError(null);
    try {
      const next = await invoke<ChatGptStatus>("chatgpt_sign_in");
      setStatus(next);
      if (next.plan_usage) onSignedIn();
    } catch (err) {
      setError(typeof err === "string" ? err : String(err));
    } finally {
      setBusy(null);
    }
  };

  const signOut = async () => {
    setBusy("out");
    setError(null);
    try {
      setStatus(await invoke<ChatGptStatus>("chatgpt_sign_out"));
    } catch (err) {
      setError(typeof err === "string" ? err : String(err));
      invoke<ChatGptStatus>("chatgpt_status").then(setStatus).catch(() => undefined);
    } finally {
      setBusy(null);
    }
  };

  const signedIn = status?.signed_in ?? false;
  return (
    <div className="cloud-field-label">
      <div className="cloud-label-head">
        <span>{tr(locale, "ChatGPT account")}</span>
        <a href="https://chatgpt.com/settings/usage" target="_blank" rel="noreferrer" className="cloud-key-link">
          <span>{tr(locale, "Usage limits")}</span>
          <ExternalLink size={12} />
        </a>
      </div>
      {signedIn ? (
        <p className="cloud-drawer-note">
          {tr(locale, "Signed in as ")}<strong>{status?.email || "ChatGPT"}</strong>
          {status && !status.plan_usage && (tr(locale, ". Plan usage was not allowed: sign out and sign in again allowing it."))}
        </p>
      ) : (
        <p className="cloud-drawer-note">
          {tr(locale, "Use your ChatGPT Plus or Pro plan, no API key. Your browser opens to sign in to OpenAI; usage counts against your plan's limits.")}
        </p>
      )}
      <div className="cloud-drawer-actions-left">
        {signedIn ? (
          <button type="button" className="btn-secondary" disabled={busy !== null} onClick={() => void signOut()}>
            <LogOut size={12} />
            <span>{busy === "out" ? (tr(locale, "Signing out…")) : (tr(locale, "Sign out"))}</span>
          </button>
        ) : (
          <button type="button" className="btn-primary" disabled={busy !== null} onClick={() => void signIn()}>
            <LogIn size={12} />
            <span>{busy === "in" ? (tr(locale, "Waiting for the browser…")) : (tr(locale, "Sign in with ChatGPT"))}</span>
          </button>
        )}
        {busy === "in" && (
          <button type="button" className="btn-secondary" onClick={() => void invoke("chatgpt_cancel_sign_in")}>
            {tr(locale, "Cancel")}
          </button>
        )}
      </div>
      {error && <div className="cloud-drawer-error" role="alert">{error}</div>}
    </div>
  );
}
