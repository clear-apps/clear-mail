import type { ReactNode } from "react";
import { Logo } from "./Logo";

/** 44px top bar (Mail 1a): brand + app name, global search, sync state, settings, avatar. */
export function TopBar({ appName, search, right }: { appName: string; search?: ReactNode; right?: ReactNode }) {
  return (
    <header className="rk-topbar">
      <div className="rk-topbar-brand">
        <Logo />
        <span className="rk-brand-name">Clear</span>
        <span className="rk-brand-app">{appName}</span>
      </div>
      {search}
      <div className="rk-topbar-right">{right}</div>
    </header>
  );
}

export function SearchTrigger({
  placeholder,
  shortcut,
  icon,
  onOpen,
}: {
  placeholder: string;
  shortcut: string;
  icon: ReactNode;
  onOpen: () => void;
}) {
  return (
    <button type="button" className="rk-search-trigger" onClick={onOpen}>
      {icon}
      <span className="rk-search-placeholder">{placeholder}</span>
      <kbd className="rk-kbd">{shortcut}</kbd>
    </button>
  );
}

export type SyncState = "synced" | "syncing" | "offline";

export function SyncIndicator({ state, label }: { state: SyncState; label: string }) {
  return (
    <span className="rk-sync" data-state={state} role="status">
      <span className="rk-sync-dot" />
      {label}
    </span>
  );
}

export function Avatar({ initials, size = 26 }: { initials: string; size?: number }) {
  return (
    <span className="rk-avatar" style={{ width: size, height: size, fontSize: Math.round(size * 0.42) }}>
      {initials}
    </span>
  );
}
