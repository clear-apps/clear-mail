import { useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { listTime } from "../mail/format";
import { request } from "../shell/intents";
import { tools, type SearchResults } from "./api";

export interface Command {
  id: string;
  icon: string;
  label: string;
  run: () => void;
}

type Item = { key: string; icon: string; title: string; sub: string; right: string; run: () => void };

const FILTERS: [string, string, string][] = [
  ["has:attachment", "ph-paperclip", "search.f.attachment"],
  ["is:unread", "ph-envelope-simple", "search.f.unread"],
  ["is:flagged", "ph-flag", "search.f.flagged"],
  ["in:inbox", "ph-tray", "search.f.inbox"],
  ["in:sent", "ph-paper-plane-tilt", "search.f.sent"],
];

/** Global search ⌘K (design 5h): mail, people, events, tasks and commands, with operators and an offline index. */
export function SearchPalette({
  commands,
  onClose,
  onOpenApp,
  onSearchMail,
}: {
  commands: Command[];
  onClose: () => void;
  onOpenApp: (app: string) => void;
  onSearchMail: (q: string) => void;
}) {
  const { t } = useTranslation();
  const [q, setQ] = useState("");
  const [res, setRes] = useState<SearchResults | null>(null);
  const [hi, setHi] = useState(0);
  const input = useRef<HTMLInputElement>(null);

  useEffect(() => input.current?.focus(), []);
  useEffect(() => {
    if (!q.trim()) return setRes(null);
    let stale = false;
    const id = window.setTimeout(() => void tools.search(q).then((r) => !stale && (setRes(r), setHi(0))), 120);
    return () => {
      stale = true;
      window.clearTimeout(id);
    };
  }, [q]);

  const groups = useMemo(() => {
    const cmd = commands.filter((c) => !q.trim() || c.label.toLowerCase().includes(q.toLowerCase().replace(/\w+:\S+/g, "").trim()));
    const g: [string, Item[]][] = [];
    if (res) {
      g.push([
        t("search.mail"),
        [
          ...(res.mail.length > 6 ? [{ key: "mail-all", icon: "ph-list-magnifying-glass", title: t("search.allInMail", { n: res.mail.length }), sub: "", right: "", run: () => onSearchMail(q) }] : []),
          ...res.mail.slice(0, 6).map((m) => ({
          key: `m${m.id}`,
          icon: m.hasInvite ? "ph-calendar-blank" : m.hasAttachments ? "ph-paperclip" : "ph-envelope-simple",
          title: m.subject || t("mail.noSubject"),
          sub: `${m.from.name || m.from.email} · ${m.preview}`,
          right: listTime(m.date, t),
          run: () => request({ kind: "open-message", id: m.id }),
        })),
        ],
      ]);
      g.push([
        t("search.people"),
        res.people.map((p) => ({
          key: `p${p.email}`,
          icon: "ph-user",
          title: p.name || p.email,
          sub: [p.email, p.detail].filter(Boolean).join(" · "),
          right: "",
          run: () => request({ kind: "compose", to: [{ name: p.name, email: p.email }] }),
        })),
      ]);
      g.push([
        t("search.events"),
        res.events.map((e) => ({
          key: `e${e.eventId}`,
          icon: "ph-calendar-blank",
          title: e.summary,
          sub: e.location,
          right: new Date(e.start * 1000).toLocaleDateString("en-GB", { weekday: "short", day: "numeric", month: "short" }),
          run: () => onOpenApp("calendar"),
        })),
      ]);
      g.push([
        t("search.tasks"),
        res.tasks.map((x) => ({ key: `t${x.taskId}`, icon: "ph-check-square", title: x.title, sub: "", right: x.due ? new Date(x.due * 1000).toLocaleDateString("en-GB", { day: "numeric", month: "short", timeZone: "UTC" }) : "", run: () => onOpenApp("tasks") })),
      ]);
    }
    g.push([t("search.actions"), cmd.slice(0, 6).map((c) => ({ key: `c${c.id}`, icon: c.icon, title: c.label, sub: "", right: "", run: c.run }))]);
    return g.filter(([, items]) => items.length);
  }, [res, commands, q, t, onOpenApp, onSearchMail]);

  const flat = groups.flatMap(([, items]) => items);
  const go = (i: Item) => {
    i.run();
    onClose();
  };
  const toggle = (op: string) => setQ((x) => (x.includes(op) ? x.replace(op, "").replace(/\s+/g, " ").trim() : `${x} ${op}`.trim()));

  // Highlight operators like the design: "budget q4 from:ioana has:attachment".
  const parts = q.split(/(\s+)/);

  let idx = -1;
  return (
    <div className="sp-backdrop" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div className="sp" role="dialog" aria-label={t("search.title")}>
        <div className="sp-input">
          <i className="ph ph-magnifying-glass" />
          <div className="sp-field">
            <div className="sp-mirror" aria-hidden>
              {parts.map((p, i) => (
                <span key={i} data-op={/^\w+:\S*$/.test(p)}>
                  {p}
                </span>
              ))}
            </div>
            <input
              ref={input}
              value={q}
              placeholder={t("topbar.search")}
              onChange={(e) => setQ(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Escape") onClose();
                if (e.key === "ArrowDown") (e.preventDefault(), setHi((h) => Math.min(h + 1, flat.length - 1)));
                if (e.key === "ArrowUp") (e.preventDefault(), setHi((h) => Math.max(h - 1, 0)));
                if (e.key === "Enter" && flat[hi]) go(flat[hi]);
              }}
            />
          </div>
          <kbd className="rk-kbd">esc</kbd>
        </div>
        <div className="sp-filters">
          {FILTERS.map(([op, icon, label]) => (
            <button key={op} type="button" className="sp-chip" aria-pressed={q.includes(op)} onClick={() => toggle(op)}>
              <i className={`ph ${icon}`} />
              {t(label)}
            </button>
          ))}
          <span className="mk-muted sp-ops">{t("search.opsHint")}</span>
        </div>
        <div className="sp-results">
          {groups.map(([name, items]) => (
            <div key={name} className="sp-group">
              <div className="rk-label">{name}</div>
              {items.map((it) => {
                idx += 1;
                const me = idx;
                return (
                  <button key={it.key} type="button" className="sp-item" aria-selected={me === hi} onMouseEnter={() => setHi(me)} onClick={() => go(it)}>
                    <i className={`ph ${it.icon}`} />
                    <span className="sp-item-main">
                      <span className="sp-item-title">{it.title}</span>
                      {it.sub && <span className="sp-item-sub">{it.sub}</span>}
                    </span>
                    <span className="mk-muted">{it.right}</span>
                  </button>
                );
              })}
            </div>
          ))}
          {res && flat.length === 0 && <div className="mk-empty">{t("search.nothing")}</div>}
        </div>
        <div className="sp-foot">
          <span>↑↓ {t("search.navigate")}</span>
          <span>↵ {t("search.open")}</span>
          <span className="sp-foot-right">
            <i className="ph ph-cloud-slash" />
            {res ? t("search.index", { accounts: res.accounts, items: res.indexed.toLocaleString("en-GB"), ms: res.ms }) : t("search.offline")}
          </span>
        </div>
      </div>
    </div>
  );
}
