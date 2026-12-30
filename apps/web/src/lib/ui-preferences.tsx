"use client";

import { createContext, useCallback, useContext, useEffect, useRef, useState, type ReactNode } from "react";
import type { components } from "./api.generated";

type Preferences = Pick<components["schemas"]["GeneralSettings"], "locale" | "theme">;
type PreferenceContext = Preferences & {
  t: (en: string, vi: string) => string;
  refresh: () => void;
  status: "loading" | "ready" | "unavailable";
};
const defaults: Preferences = {locale: "vi", theme: "dark"};
const PreferenceContext = createContext<PreferenceContext>({
  ...defaults, t: (en, vi) => defaults.locale === "vi" ? vi : en, refresh: () => {}, status: "loading",
});

export function UiPreferencesProvider({children, authenticated}: {children: ReactNode; authenticated: boolean}) {
  const [preferences, setPreferences] = useState(defaults);
  const [status, setStatus] = useState<PreferenceContext["status"]>("loading");
  const pending = useRef<AbortController | null>(null);

  const refresh = useCallback(() => {
    if (!authenticated) return;
    pending.current?.abort();
    const ctl = new AbortController();
    pending.current = ctl;
    void (async () => {
      try {
        const result = await fetch("/api/v1/settings", {
          cache: "no-store", credentials: "same-origin", signal: ctl.signal,
        });
        if (!result.ok) throw new Error("Settings unavailable");
        const response: components["schemas"]["GeneralResponse"] = await result.json();
        const {locale, theme} = response.settings;
        if ((locale !== "vi" && locale !== "en") || (theme !== "light" && theme !== "dark")) {
          throw new Error("Invalid preference");
        }
        if (!ctl.signal.aborted) {
          setPreferences({locale, theme});
          setStatus("ready");
        }
      } catch {
        if (!ctl.signal.aborted) setStatus("unavailable");
      } finally {
        if (pending.current === ctl) pending.current = null;
      }
    })();
  }, [authenticated]);

  useEffect(() => {
    if (!authenticated) return;
    refresh();
    return () => pending.current?.abort();
  }, [authenticated, refresh]);
  useEffect(() => {
    document.documentElement.lang = preferences.locale;
    document.documentElement.dataset.theme = preferences.theme;
  }, [preferences]);
  const t = useCallback((en: string, vi: string) => preferences.locale === "vi" ? vi : en, [preferences.locale]);

  return <PreferenceContext.Provider value={{...preferences, t, refresh, status}}>{children}</PreferenceContext.Provider>;
}

export function useUiPreferences() {
  return useContext(PreferenceContext);
}
