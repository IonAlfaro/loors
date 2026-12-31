/** The notice at the bottom of the Studio, which goes away by itself. */

import { useCallback, useEffect, useState } from "react";
import { BOOT_REJECTED_DRAFTS } from "../../store/useGraphStore";
import { type Locale, tr } from "../../translations/translate.ts";

export function useBanner({ locale }: { locale: Locale }) {
  const [banner, setBannerText] = useState<string | null>(null);
  // Notices are transient: each call restarts the timer, even for a repeated
  // message, and hovering the toast keeps it on screen.
  const [bannerSeq, setBannerSeq] = useState(0);
  const [bannerHovered, setBannerHovered] = useState(false);
  const setBanner = useCallback((text: string | null) => {
    setBannerText(text);
    setBannerSeq((n) => n + 1);
  }, []);
  // A restored draft that is malformed was dropped at boot: say so once instead of starting silently.
  useEffect(() => {
    if (BOOT_REJECTED_DRAFTS.length === 0) return;
    const first = BOOT_REJECTED_DRAFTS[0];
    setBanner(tr(locale, "The workflow \"{name}\" is malformed and was not loaded: {reason}", { name: first.name, reason: first.reason }));
    BOOT_REJECTED_DRAFTS.length = 0;
  }, [locale, setBanner]);
  useEffect(() => {
    if (!banner || bannerHovered) return;
    const ms = Math.min(9000, 3500 + banner.length * 40);
    const timer = window.setTimeout(() => setBannerText(null), ms);
    return () => window.clearTimeout(timer);
  }, [banner, bannerSeq, bannerHovered]);

  return { setBanner, banner, setBannerText, bannerSeq, setBannerSeq, bannerHovered, setBannerHovered };
}
