/** True on macOS. Shortcut labels show ⌘ on macOS and Ctrl on Windows/Linux. */
export const isMac = typeof navigator !== "undefined" && /Mac|iPhone|iPad/.test(navigator.platform || navigator.userAgent);

/** Format a shortcut written as "Mod+K" for the current OS. */
export function shortcutLabel(combo: string): string {
  return combo
    .split("+")
    .map((k) => (k === "Mod" ? (isMac ? "⌘" : "Ctrl") : k))
    .join(isMac ? "" : "+");
}
