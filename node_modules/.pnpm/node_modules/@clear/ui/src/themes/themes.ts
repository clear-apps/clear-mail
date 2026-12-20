/**
 * The 6 Clear themes (S3). Ported 1:1 from `themeVars()` in designs/Clear Mail.dc.html.
 * Every theme is the same token set regenerated in OKLCH; light themes invert the 100–900 ramps,
 * so components need no per-theme code. Nocturne Dark is "native": its values are the defaults
 * in nocturne.css, so it only sets --canvas.
 */

export type ThemeId = "nocturne-dark" | "nocturne-light" | "graphite" | "sand" | "forest" | "high-contrast";

export interface ThemeDef {
  id: ThemeId;
  name: string;
  /** Short label shown on the theme card (i18n key suffix). */
  mode: "dark" | "light" | "dark-a11y";
  native?: boolean;
  light?: boolean;
  hc?: boolean;
  bg: string;
  surface: string;
  text: string;
  accent: string;
  /** Muted text colour for the theme card preview. */
  muted?: string;
  /** Neutral / accent hue and chroma for the generated ramps. */
  nH?: number;
  nC?: number;
  aH?: number;
  aC?: number;
  /** Outer canvas colour (behind cards). */
  canvas: string;
}

export const THEMES: readonly ThemeDef[] = [
  { id: "nocturne-dark", name: "Nocturne Dark", mode: "dark", native: true, bg: "#161826", surface: "#232532", text: "#e9e9ed", accent: "#9184d9", muted: "#9397ab", canvas: "#10121c" },
  { id: "nocturne-light", name: "Nocturne Light", mode: "light", light: true, bg: "oklch(0.975 0.004 277)", surface: "oklch(0.995 0.002 277)", text: "oklch(0.24 0.02 277)", accent: "oklch(0.52 0.14 289)", nH: 277, nC: 0.02, aH: 289, aC: 0.13, canvas: "oklch(0.92 0.007 277)" },
  { id: "graphite", name: "Graphite", mode: "dark", bg: "oklch(0.19 0.003 250)", surface: "oklch(0.235 0.004 250)", text: "oklch(0.94 0.003 250)", accent: "oklch(0.74 0.1 190)", nH: 250, nC: 0.008, aH: 190, aC: 0.1, canvas: "oklch(0.145 0.003 250)" },
  { id: "sand", name: "Sand", mode: "light", light: true, bg: "oklch(0.965 0.01 80)", surface: "oklch(0.99 0.006 80)", text: "oklch(0.26 0.02 60)", accent: "oklch(0.53 0.13 40)", nH: 70, nC: 0.018, aH: 40, aC: 0.12, canvas: "oklch(0.9 0.015 80)" },
  { id: "forest", name: "Forest", mode: "dark", bg: "oklch(0.2 0.014 165)", surface: "oklch(0.245 0.016 165)", text: "oklch(0.94 0.008 150)", accent: "oklch(0.76 0.11 145)", nH: 165, nC: 0.02, aH: 145, aC: 0.11, canvas: "oklch(0.155 0.012 165)" },
  { id: "high-contrast", name: "High Contrast", mode: "dark-a11y", hc: true, bg: "oklch(0.12 0.005 277)", surface: "oklch(0.18 0.008 277)", text: "oklch(0.985 0.003 277)", accent: "oklch(0.82 0.12 289)", nH: 277, nC: 0.01, aH: 289, aC: 0.12, canvas: "oklch(0.08 0.004 277)" },
];

export const DEFAULT_THEME: ThemeId = "nocturne-dark";

const STEPS = [100, 200, 300, 400, 500, 600, 700, 800, 900] as const;
/** Shared ramp lightness scale (README › Design Tokens). Reversed for light themes. */
export const RAMP_LIGHTNESS = [0.97, 0.93, 0.87, 0.78, 0.67, 0.57, 0.47, 0.37, 0.28] as const;

export function getTheme(id: string | null | undefined): ThemeDef {
  return THEMES.find((t) => t.id === id) ?? THEMES[0];
}

/** Muted colour used on the theme cards (design: derived when the theme doesn't set one). */
export function cardMuted(t: ThemeDef): string {
  return t.muted ?? (t.light ? `oklch(0.5 0.015 ${t.nH})` : `oklch(0.67 0.015 ${t.nH})`);
}

/** CSS custom properties for a theme. Identical output to the design's themeVars(). */
export function themeVars(t: ThemeDef): Record<string, string> {
  const v: Record<string, string> = { "--canvas": t.canvas };
  if (t.native) return v;
  const ramp = (p: string, C: number, H: number) =>
    STEPS.forEach((s, i) => {
      let l: number = t.light ? RAMP_LIGHTNESS[8 - i] : RAMP_LIGHTNESS[i];
      if (t.hc && !t.light) l = Math.min(0.99, l + (i < 5 ? 0.04 : -0.04));
      v[`--color-${p}-${s}`] = `oklch(${l} ${(C * (1 - Math.abs(l - 0.62))).toFixed(3)} ${H})`;
    });
  ramp("neutral", t.nC!, t.nH!);
  ramp("accent", t.aC!, t.aH!);
  ramp("accent-2", t.aC! * 0.7, t.aH!);
  Object.assign(v, {
    "--color-bg": t.bg,
    "--color-surface": t.surface,
    "--color-text": t.text,
    "--color-accent": t.accent,
    "--color-accent-2": t.accent,
    "--color-divider": `color-mix(in srgb, ${t.text} ${t.hc ? 34 : t.light ? 13 : 16}%, transparent)`,
    "--shadow-sm": "0 0 0 1px var(--color-neutral-800)",
    "--shadow-md": t.light
      ? "0 0 0 1px var(--color-neutral-800), 0 6px 18px rgba(30,30,60,0.10)"
      : "0 0 0 1px var(--color-neutral-700), 0 6px 18px rgba(0,0,0,0.55)",
    "--shadow-lg": t.light
      ? "0 0 0 1px var(--color-neutral-700), 0 16px 40px rgba(30,30,60,0.16)"
      : "0 0 0 1px var(--color-neutral-500), 0 16px 40px rgba(0,0,0,0.65)",
  });
  return v;
}

let applied: string[] = [];

/**
 * Swap theme variables at the root (README › Interactions: "Theme switch swaps CSS variables at the root").
 * Removes the previous theme's overrides first, so switching back to Nocturne Dark restores the CSS defaults.
 */
export function applyTheme(id: string | null | undefined, root: HTMLElement = document.documentElement): ThemeDef {
  const t = getTheme(id);
  const v = themeVars(t);
  applied.forEach((k) => root.style.removeProperty(k));
  applied = Object.keys(v);
  for (const k of applied) root.style.setProperty(k, v[k]);
  root.dataset.theme = t.id;
  root.style.colorScheme = t.light ? "light" : "dark";
  return t;
}
