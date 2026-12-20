// Clear Mail / Docs / Sheets as separate programs: a document or workbook opens in a window of its
// own (like Word and Excel), so windows can sit side by side; Mail has one window (src-tauri windows.rs).
import { invoke } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { live } from "../mail/api";

export const openInWindow = (kind: "mail" | "docs" | "sheets", file?: string | null) => invoke<void>("open_window", { kind, file: file ?? null });

/** "Contract.docx – Clear Docs" in the title bar and on the taskbar. */
export function setWindowTitle(program: string, file?: string | null) {
  const name = file ? file.split(/[\\/]/).pop() : null;
  const title = name ? `${name} – ${program}` : program;
  document.title = title;
  if (live) void getCurrentWindow().setTitle(title).catch(() => {});
}
