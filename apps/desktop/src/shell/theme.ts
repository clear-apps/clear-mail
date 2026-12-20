import { isTauri } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { DEFAULT_THEME, applyTheme, getTheme, type ThemeId } from "@clear/ui";

// Interim storage: per-device localStorage. Milestone 1.3 moves this into the per-user
// settings store (Rust side) so it follows the account.
const KEY = "clear.theme";

export function loadTheme(): ThemeId {
  try {
    return getTheme(localStorage.getItem(KEY)).id;
  } catch {
    return DEFAULT_THEME;
  }
}

export function setTheme(id: ThemeId): void {
  const t = applyTheme(id);
  try {
    localStorage.setItem(KEY, t.id);
  } catch {
    /* storage unavailable: theme still applies for this session */
  }
  // Native title bar follows the theme (Windows/macOS; Linux depends on the desktop environment).
  if (isTauri()) void getCurrentWindow().setTheme(t.light ? "light" : "dark").catch(() => {});
}
