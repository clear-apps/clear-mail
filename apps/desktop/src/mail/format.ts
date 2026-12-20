import type { Address } from "./api";
import { HAS_SUITE } from "../shell/apps";

export function initials(a: Address): string {
  const src = (a.name || a.email.split("@")[0]).replace(/[^\p{L}\p{N} ]/gu, " ").trim();
  const parts = src.split(/\s+/).filter(Boolean);
  if (parts.length === 0) return "?";
  if (parts.length === 1) return parts[0].slice(0, 2).toUpperCase();
  return (parts[0][0] + parts[parts.length - 1][0]).toUpperCase();
}

export function displayName(a: Address): string {
  return a.name || a.email;
}

const sameDay = (a: Date, b: Date) => a.getFullYear() === b.getFullYear() && a.getMonth() === b.getMonth() && a.getDate() === b.getDate();

/** List time like the design: "10:42", "Yesterday", "Wed", "12 Nov", "12 Nov 2025". */
export function listTime(ts: number, t: (k: string) => string, now = new Date()): string {
  if (!ts) return "";
  const d = new Date(ts * 1000);
  if (sameDay(d, now)) return d.toLocaleTimeString("en-GB", { hour: "2-digit", minute: "2-digit" });
  const y = new Date(now);
  y.setDate(now.getDate() - 1);
  if (sameDay(d, y)) return t("mail.time.yesterday");
  const diff = (now.getTime() - d.getTime()) / 86_400_000;
  if (diff < 7 && diff > 0) return d.toLocaleDateString("en-GB", { weekday: "short" });
  if (d.getFullYear() === now.getFullYear()) return d.toLocaleDateString("en-GB", { day: "numeric", month: "short" });
  return d.toLocaleDateString("en-GB", { day: "numeric", month: "short", year: "numeric" });
}

/** Reading pane time: "Today 10:42", "Yesterday 16:20", "Wed 12 Nov 09:05". */
export function fullTime(ts: number, t: (k: string) => string, now = new Date()): string {
  if (!ts) return "";
  const d = new Date(ts * 1000);
  const hm = d.toLocaleTimeString("en-GB", { hour: "2-digit", minute: "2-digit" });
  if (sameDay(d, now)) return `${t("mail.time.today")} ${hm}`;
  const y = new Date(now);
  y.setDate(now.getDate() - 1);
  if (sameDay(d, y)) return `${t("mail.time.yesterday")} ${hm}`;
  return `${d.toLocaleDateString("en-GB", { weekday: "short", day: "numeric", month: "short", year: d.getFullYear() === now.getFullYear() ? undefined : "numeric" })} ${hm}`;
}

/** Absolute date for quote headers: "Fri, 13 Nov 2026, 10:42". */
export function absoluteTime(ts: number): string {
  return new Date(ts * 1000).toLocaleString("en-GB", { weekday: "short", day: "numeric", month: "short", year: "numeric", hour: "2-digit", minute: "2-digit" });
}

export function fileSize(n: number): string {
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${Math.round(n / 1024)} KB`;
  if (n < 1024 ** 3) return `${(n / 1024 / 1024).toFixed(1)} MB`;
  return `${(n / 1024 ** 3).toFixed(1)} GB`;
}

/** Which Clear app opens a file (Mail 1a attachment cards: "opens in Sheets/Docs"). */
export function opensIn(name: string): "sheets" | "docs" | null {
  const ext = name.split(".").pop()?.toLowerCase() ?? "";
  if (!HAS_SUITE) return null;
  if (["xlsx", "xlsm", "xls", "xlsb", "ods", "csv", "tsv"].includes(ext)) return "sheets";
  if (["docx", "docm", "doc", "dotx", "rtf", "odt", "pdf", "md"].includes(ext)) return "docs";
  return null;
}

export function fileIcon(name: string): string {
  const ext = name.split(".").pop()?.toLowerCase() ?? "";
  if (["xlsx", "xlsm", "xls", "xlsb", "ods", "csv", "tsv"].includes(ext)) return "ph-table";
  if (["docx", "docm", "doc", "dotx", "rtf", "odt", "md", "txt"].includes(ext)) return "ph-file-text";
  if (ext === "pdf") return "ph-file-pdf";
  if (["png", "jpg", "jpeg", "gif", "webp", "svg", "heic"].includes(ext)) return "ph-image";
  if (["zip", "rar", "7z"].includes(ext)) return "ph-file-zip";
  if (["pptx", "ppt", "odp"].includes(ext)) return "ph-presentation-chart";
  if (ext === "ics") return "ph-calendar-blank";
  return "ph-file";
}

export function addrToString(list: Address[]): string {
  return list.map((a) => (a.name ? `${a.name} <${a.email}>` : a.email)).join(", ");
}

/** "Re: " / "Fwd: " prefixes without stacking. */
export function prefixSubject(prefix: "Re" | "Fwd", subject: string): string {
  const re = prefix === "Re" ? /^(re|aw|răsp)\s*:/i : /^(fwd?|wg|tr)\s*:/i;
  return re.test(subject.trim()) ? subject : `${prefix}: ${subject}`;
}

export function escapeHtml(s: string): string {
  return s.replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c]!);
}

export function textToHtml(s: string): string {
  return escapeHtml(s).replace(/\r?\n/g, "<br>");
}
