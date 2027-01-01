/** The first steps in Agent Mode when there is no model yet. */

import { Boxes, Check, Cloud, Download, X } from "lucide-react";
import { hasAvailableCloudModels } from "../../lib/cloudProviders";
import type { AgentWorkspaceCtx } from "./useAgentWorkspaceState";
import { runtimeProgressText } from "../../lib/runtimeProgress";
import { tr } from "../../translations/translate.ts";

export function WorkspaceOnboarding({ ctx }: { ctx: AgentWorkspaceCtx }) {
  const { locale, t, localModels, cloudProviders, autoInstallingRt, rtInstallProgress, installedBackends, setupChecked, onboardingDismissed, handleAutoInstallRuntime, dismissOnboarding } = ctx;
  return (
    <>
      {/* First-run setup modal (only shown once on fresh install until configured or skipped) */}
      {setupChecked &&
        !onboardingDismissed &&
        !(
          (installedBackends.length > 0 && localModels.length > 0) ||
          cloudProviders.some(hasAvailableCloudModels)
        ) && (
          <div className="modal-backdrop" onClick={dismissOnboarding}>
            <div
              className="modal-card"
              style={{ maxWidth: 460, padding: "20px 22px 18px" }}
              onClick={(e) => e.stopPropagation()}
            >
              <div
                style={{
                  display: "flex",
                  alignItems: "flex-start",
                  justifyContent: "space-between",
                  gap: 12,
                  marginBottom: 18,
                }}
              >
                <div style={{ display: "flex", flexDirection: "column", gap: 4 }}>
                  <h3 style={{ margin: 0, fontSize: 16, fontWeight: 600, letterSpacing: "-0.01em" }}>
                    {tr(locale, "Welcome to Loors")}
                  </h3>
                  <span style={{ fontSize: 12.5, color: "var(--muted)", lineHeight: 1.4 }}>
                    {t("onboarding.title")}
                  </span>
                </div>
                <button
                  type="button"
                  className="icon-btn"
                  style={{ flexShrink: 0, marginTop: -2, marginRight: -4 }}
                  onClick={dismissOnboarding}
                  title={tr(locale, "Close")}
                >
                  <X size={16} />
                </button>
              </div>

              <div className="onboarding-card" style={{ border: "none", padding: 0, background: "transparent", width: "100%", maxWidth: "none", gap: 8 }}>
                <div style={{ fontSize: 10.5, fontWeight: 600, color: "var(--subtle)", textTransform: "uppercase", letterSpacing: "0.06em" }}>
                  {t("onboarding.optA")}
                </div>

                <button
                  type="button"
                  className={`onboarding-step ${installedBackends.length > 0 ? "is-done" : ""}`}
                  disabled={autoInstallingRt}
                  onClick={() => {
                    if (installedBackends.length > 0) {
                      dismissOnboarding();
                      window.dispatchEvent(new CustomEvent("loors:open-runtime-modal"));
                    } else {
                      void handleAutoInstallRuntime();
                    }
                  }}
                >
                  <span className="onboarding-step-num">
                    {installedBackends.length > 0 ? <Check size={12} /> : <Download size={12} />}
                  </span>
                  <div className="onboarding-step-text">
                    <strong>
                      {installedBackends.length > 0
                        ? t("onboarding.rtReady")
                        : autoInstallingRt
                          ? t("onboarding.rtInstalling")
                          : t("onboarding.rtInstallCta")}
                    </strong>
                    <span>
                      {installedBackends.length > 0
                        ? `${t("onboarding.rtInstalledPrefix")} (${installedBackends.join(", ")})`
                        : rtInstallProgress
                          ? runtimeProgressText(locale, rtInstallProgress)
                          : t("onboarding.rtInstallDesc")}
                    </span>
                  </div>
                </button>

                {autoInstallingRt && rtInstallProgress?.percent !== null && rtInstallProgress?.percent !== undefined && (
                  <div className="progress-track" style={{ marginTop: -2 }}>
                    <div
                      className="progress-fill"
                      style={{
                        width: `${Math.min(100, Math.max(0, rtInstallProgress.percent))}%`,
                      }}
                    />
                  </div>
                )}

                <button
                  type="button"
                  className={`onboarding-step ${localModels.length > 0 ? "is-done" : ""}`}
                  onClick={() => {
                    dismissOnboarding();
                    window.dispatchEvent(new CustomEvent("loors:open-models-modal"));
                  }}
                >
                  <span className="onboarding-step-num">
                    {localModels.length > 0 ? <Check size={12} /> : <Boxes size={12} />}
                  </span>
                  <div className="onboarding-step-text">
                    <strong>{t("onboarding.ggufCta")}</strong>
                    <span>
                      {localModels.length > 0
                        ? `${localModels.length} ${t("onboarding.ggufDetected")}`
                        : t("onboarding.ggufDesc")}
                    </span>
                  </div>
                </button>

                <div style={{ fontSize: 10.5, fontWeight: 600, color: "var(--subtle)", textTransform: "uppercase", letterSpacing: "0.06em", marginTop: 8 }}>
                  {t("onboarding.optB")}
                </div>

                <button
                  type="button"
                  className="onboarding-step"
                  onClick={() => {
                    dismissOnboarding();
                    window.dispatchEvent(
                      new CustomEvent("loors:open-models-modal", {
                        detail: { tab: "cloud" },
                      })
                    );
                  }}
                >
                  <span className="onboarding-step-num">
                    <Cloud size={12} />
                  </span>
                  <div className="onboarding-step-text">
                    <strong>{t("onboarding.cloudCta")}</strong>
                    <span>{t("onboarding.cloudDesc")}</span>
                  </div>
                </button>
              </div>

              <div
                style={{
                  display: "flex",
                  justifyContent: "flex-end",
                  marginTop: 16,
                  paddingTop: 12,
                  borderTop: "1px solid var(--border)",
                }}
              >
                <button
                  type="button"
                  className="btn-secondary"
                  style={{ fontSize: 12, padding: "5px 12px" }}
                  onClick={dismissOnboarding}
                >
                  {tr(locale, "Skip for now")}
                </button>
              </div>
            </div>
          </div>
        )}
    </>
  );
}
