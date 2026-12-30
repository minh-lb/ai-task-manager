"use client";

import Link from "next/link";
import {usePathname} from "next/navigation";
import {useEffect, useState, type ReactNode} from "react";
import {getSession} from "../lib/api";
import {UiPreferencesProvider, useUiPreferences} from "../lib/ui-preferences";

const navigation = [
  ["/tasks/", "Tasks", "Công việc"],
  ["/projects/", "Projects", "Dự án"],
  ["/chat/", "Chat", "Trò chuyện"],
  ["/settings/", "Settings", "Cài đặt"],
] as const;
type Connection = "connecting" | "ready" | "expired";

function NavigationShell({children, connection}: {children: ReactNode; connection: Connection}) {
  const pathname = usePathname();
  const {t, status, refresh} = useUiPreferences();
  return <div className="shell">
    <header><strong>AI Task Manager</strong><span role="status">{connection === "ready"
      ? t("Local session ready", "Phiên cục bộ sẵn sàng")
      : connection === "expired"
        ? t("Session unavailable", "Phiên không khả dụng")
        : t("Connecting…", "Đang kết nối…")}</span></header>
    <nav aria-label={t("Main navigation", "Điều hướng chính")}>{navigation.map(([path,en,vi]) =>
      <Link key={path} href={path} aria-current={(pathname === path || pathname === path.slice(0,-1) || (pathname === "/" && path === "/tasks/")) ? "page" : undefined}>{t(en,vi)}</Link>
    )}</nav>
    <main>
      {connection === "ready" ? <>
        {status === "unavailable" && <p role="status">{t("Unable to load interface preferences.", "Không tải được tùy chọn giao diện.")} <button type="button" onClick={refresh}>{t("Retry", "Thử lại")}</button></p>}
        {children}
      </> : connection === "expired"
        ? <p>{t("Restart the local app to open an authenticated session.", "Khởi động lại ứng dụng cục bộ để mở phiên xác thực.")}</p>
        : <p>{t("Checking local session…", "Đang kiểm tra phiên cục bộ…")}</p>}
    </main>
  </div>;
}

export function Shell({children}: {children: ReactNode}) {
  const [connection, setConnection] = useState<Connection>("connecting");
  useEffect(() => {
    let active = true;
    getSession().then(() => {if (active) setConnection("ready");}, () => {if (active) setConnection("expired");});
    return () => {active = false;};
  }, []);
  return <UiPreferencesProvider authenticated={connection === "ready"}>
    <NavigationShell connection={connection}>{children}</NavigationShell>
  </UiPreferencesProvider>;
}
