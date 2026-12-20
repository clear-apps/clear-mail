import { THEMES, cardMuted, type ThemeId } from "../themes/themes";

/**
 * Theme cards from Mail section 2: each card previews its own theme
 * (ground, surface with text/muted lines and an outlined accent button).
 */
export function ThemePicker({
  value,
  onChange,
  modeLabel,
}: {
  value: ThemeId;
  onChange: (id: ThemeId) => void;
  modeLabel: (mode: "dark" | "light" | "dark-a11y") => string;
}) {
  return (
    <div className="rk-theme-grid" role="radiogroup">
      {THEMES.map((t) => {
        const selected = t.id === value;
        return (
          <button
            key={t.id}
            type="button"
            role="radio"
            aria-checked={selected}
            className="rk-theme-card"
            onClick={() => onChange(t.id)}
            style={{
              background: t.bg,
              boxShadow: selected ? `0 0 0 2px ${t.accent}, 0 8px 24px rgba(0,0,0,.35)` : "0 0 0 1px rgba(128,128,140,.25)",
            }}
          >
            <span className="rk-theme-preview" style={{ background: t.surface }}>
              <span style={{ width: "70%", background: t.text }} />
              <span style={{ width: "45%", background: cardMuted(t) }} />
              <span className="rk-theme-btn" style={{ borderColor: t.accent }} />
            </span>
            <span className="rk-theme-meta">
              <span style={{ color: t.text }}>{t.name}</span>
              <span style={{ color: cardMuted(t) }}>{modeLabel(t.mode)}</span>
            </span>
          </button>
        );
      })}
    </div>
  );
}
