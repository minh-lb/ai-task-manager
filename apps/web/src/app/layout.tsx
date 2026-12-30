import type { ReactNode } from "react";
import { Shell } from "../components/shell";
import "./globals.css";
export const metadata = { title: "AI Task Manager" };
export default function Layout({children}:{children:ReactNode}) {
  return <html lang="vi" data-theme="dark"><body><Shell>{children}</Shell></body></html>
}
