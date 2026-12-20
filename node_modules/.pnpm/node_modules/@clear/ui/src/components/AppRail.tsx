import type { ReactNode } from "react";

export interface RailItem {
  id: string;
  label: string;
  icon: ReactNode;
}

/** 56px vertical app rail (Mail 1a). Selected item: accent icon + accent 12% tint. */
export function AppRail({
  items,
  active,
  onSelect,
  footer,
}: {
  items: RailItem[];
  active: string;
  onSelect: (id: string) => void;
  footer?: ReactNode;
}) {
  return (
    <nav className="rk-rail" aria-label="Apps">
      {items.map((it) => (
        <button
          key={it.id}
          type="button"
          className="rk-rail-item"
          title={it.label}
          aria-label={it.label}
          aria-current={it.id === active ? "page" : undefined}
          onClick={() => onSelect(it.id)}
        >
          {it.icon}
        </button>
      ))}
      {footer && <div className="rk-rail-footer">{footer}</div>}
    </nav>
  );
}
