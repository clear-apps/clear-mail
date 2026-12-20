import { useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import type { Account, Folder } from "./api";

/** Snooze presets (Outlook-style): later today, tomorrow, this weekend, next week. */
export function snoozePresets(now = new Date()): { key: string; at: Date }[] {
  const at = (days: number, h: number) => {
    const d = new Date(now);
    d.setDate(d.getDate() + days);
    d.setHours(h, 0, 0, 0);
    return d;
  };
  const later = new Date(now.getTime() + 3 * 3600_000);
  later.setMinutes(0, 0, 0);
  const day = now.getDay();
  const toSat = (6 - day + 7) % 7 || 7;
  const toMon = (8 - day) % 7 || 7;
  const list = [
    { key: "tomorrow", at: at(1, 8) },
    { key: "weekend", at: at(toSat, 9) },
    { key: "nextWeek", at: at(toMon, 8) },
  ];
  if (later.getDate() === now.getDate() && later.getHours() < 21) list.unshift({ key: "laterToday", at: later });
  return list;
}

export function SnoozeMenu({ onPick }: { onPick: (until: number) => void }) {
  const { t } = useTranslation();
  const [custom, setCustom] = useState("");
  return (
    <div className="mk-menu mk-menu-right mk-later" role="menu" onClick={(e) => e.stopPropagation()}>
      <div className="mk-menu-label">{t("mail.snooze.title")}</div>
      {snoozePresets().map((p) => (
        <button key={p.key} type="button" onClick={() => onPick(Math.floor(p.at.getTime() / 1000))}>
          <i className="ph ph-clock" />
          <span>{t(`mail.snooze.${p.key}`)}</span>
          <span className="mk-sugg-mail">{p.at.toLocaleString("en-GB", { weekday: "short", hour: "2-digit", minute: "2-digit" })}</span>
        </button>
      ))}
      <div className="mk-later-custom">
        <input className="input" type="datetime-local" value={custom} onChange={(e) => setCustom(e.target.value)} aria-label={t("mail.snooze.custom")} />
        <button
          type="button"
          className="btn btn-primary"
          disabled={!custom || new Date(custom).getTime() <= Date.now()}
          onClick={() => onPick(Math.floor(new Date(custom).getTime() / 1000))}
        >
          {t("mail.snooze.set")}
        </button>
      </div>
    </div>
  );
}

/** "Move to…" (Ctrl+Shift+V): searchable folder list of the message's account. */
export function MoveDialog({
  accounts,
  folders,
  accountId,
  onPick,
  onClose,
}: {
  accounts: Account[];
  folders: Folder[];
  accountId: string;
  onPick: (folderId: number) => void;
  onClose: () => void;
}) {
  const { t } = useTranslation();
  const [q, setQ] = useState("");
  const [hi, setHi] = useState(0);
  // This account's folders first, then archives and other accounts (copy there, then delete here).
  const list = useMemo(() => {
    const match = (f: Folder) => f.role !== "all" && f.role !== "flagged" && `${f.path} ${accounts.find((a) => a.id === f.accountId)?.email ?? ""}`.toLowerCase().includes(q.toLowerCase());
    const order = (id: string) => (id === accountId ? 0 : accounts.find((a) => a.id === id)?.protocol === "local" ? 1 : 2);
    return folders.filter(match).sort((a, b) => order(a.accountId) - order(b.accountId));
  }, [folders, accounts, accountId, q]);
  const other = (f: Folder) => (f.accountId !== accountId ? accounts.find((a) => a.id === f.accountId) : undefined);
  useEffect(() => setHi(0), [q]);
  const acc = accounts.find((a) => a.id === accountId);
  return (
    <div className="dialog-backdrop mk-setup-backdrop" onClick={onClose}>
      <div className="dialog mk-move" onClick={(e) => e.stopPropagation()}>
        <div className="dialog-title">{t("mail.move.title")}</div>
        <div className="mk-help">{acc?.email}</div>
        <input
          className="input"
          autoFocus
          placeholder={t("mail.move.search")}
          value={q}
          onChange={(e) => setQ(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "ArrowDown") setHi((h) => Math.min(h + 1, list.length - 1));
            if (e.key === "ArrowUp") setHi((h) => Math.max(h - 1, 0));
            if (e.key === "Enter" && list[hi]) onPick(list[hi].id);
            if (e.key === "Escape") onClose();
          }}
        />
        <div className="mk-move-list" role="listbox">
          {list.map((f, i) => (
            <button key={f.id} type="button" role="option" aria-selected={i === hi} className="mk-folder" style={{ paddingLeft: 10 + f.depth * 14 }} onClick={() => onPick(f.id)}>
              <i className={`ph ${other(f)?.protocol === "local" ? "ph-archive-box" : "ph-folder-simple"}`} />
              <span className="mk-folder-name">{f.role ? t(`mail.folders.${f.role}`, { defaultValue: f.name }) : f.name}</span>
              {other(f) && <span className="mk-muted mk-move-acc">{other(f)!.email}</span>}
            </button>
          ))}
          {list.length === 0 && <div className="mk-empty">{t("mail.move.none")}</div>}
        </div>
      </div>
    </div>
  );
}
