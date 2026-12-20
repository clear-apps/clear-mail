import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { mail, type Account } from "../mail/api";
import { cal } from "../calendar/api";
import { utcMidnight } from "../calendar/dates";
import { tools, type OutOfOffice, type RuleStatus } from "./api";

const toLocal = (ts: number | null) => {
  if (!ts) return "";
  const d = new Date(ts * 1000);
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}T${String(d.getHours()).padStart(2, "0")}:${String(d.getMinutes()).padStart(2, "0")}`;
};
const fromLocal = (s: string) => (s ? Math.floor(new Date(s).getTime() / 1000) : null);
const MONO: Record<string, string> = { gmail: "G", microsoft: "MS", icloud: "iC", yahoo: "Y!", fastmail: "F", zoho: "Z", gmx: "GMX", proton: "P" };

function RichBox({ html, onChange, label }: { html: string; onChange: (h: string) => void; label: string }) {
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (ref.current && ref.current.innerHTML !== html) ref.current.innerHTML = html;
  }, [html]);
  const fmt = (c: string) => {
    ref.current?.focus();
    document.execCommand(c);
    onChange(ref.current?.innerHTML ?? "");
  };
  return (
    <div className="tl-rich">
      <div className="tl-rich-bar">
        {[
          ["ph-text-b", "bold"],
          ["ph-text-italic", "italic"],
          ["ph-list-bullets", "insertUnorderedList"],
        ].map(([i, c]) => (
          <button key={c} type="button" className="mk-fmt" onMouseDown={(e) => e.preventDefault()} onClick={() => fmt(c)}>
            <i className={`ph ${i}`} />
          </button>
        ))}
      </div>
      <div ref={ref} className="tl-rich-body" contentEditable suppressContentEditableWarning role="textbox" aria-label={label} onInput={() => onChange(ref.current?.innerHTML ?? "")} />
    </div>
  );
}

/** Automatic replies (design 4a). */
export function OooSettings() {
  const { t } = useTranslation();
  const [o, setO] = useState<OutOfOffice | null>(null);
  const [accounts, setAccounts] = useState<Account[]>([]);
  const [status, setStatus] = useState<RuleStatus[]>([]);
  const [sepExt, setSepExt] = useState(false);
  const [busy, setBusy] = useState(false);
  const [msg, setMsg] = useState<string | null>(null);

  useEffect(() => {
    void Promise.all([tools.ooo(), mail.accounts(), tools.ruleStatus()]).then(([x, a, s]) => {
      setO(x);
      setAccounts(a);
      setStatus(s);
      setSepExt(!!x.externalHtml);
    });
  }, []);
  if (!o) return null;
  const me = accounts[0];
  const domain = me?.email.split("@")[1] ?? "";
  const plain = o.internalHtml.replace(/<[^>]+>/g, " ").replace(/\s+/g, " ").trim();
  const untilLabel = o.until ? new Date(o.until * 1000).toLocaleDateString("en-GB", { weekday: "short", day: "numeric", month: "short" }) : "";

  const save = async (enabled: boolean) => {
    setBusy(true);
    try {
      const next = { ...o, enabled, externalHtml: sepExt ? o.externalHtml : "" };
      const st = await tools.setOoo(next);
      setStatus(st);
      setO(next);
      // Block the calendar: one all-day "Away" event across the period, shown as out of office.
      if (enabled && o.blockCalendar && o.from && o.until) {
        const cals = await cal.calendars();
        const target = cals.find((c) => !c.shared && c.permission === "owner" && c.kind !== "subscription");
        const title = t("ooo.calendarTitle");
        const existing = (await cal.occurrences(o.from - 86_400, o.until + 86_400)).find((x) => x.summary === title);
        if (target) {
          await cal.save(
            {
              calendarId: target.id,
              summary: title,
              location: "",
              description: plain,
              start: utcMidnight(new Date(o.from * 1000)),
              end: utcMidnight(new Date(o.until * 1000)) + 86_400,
              allDay: true,
              rrule: null,
              attendees: [],
              alarmMinutes: null,
              transp: "OPAQUE",
              class: "PUBLIC",
              joinUrl: null,
              busyStatus: "OOF",
            },
            existing?.eventId ?? null,
            false,
          );
        }
      }
      let note = enabled ? (st.every((s) => s.mode === "server") ? t("ooo.onServer") : t("ooo.onDesktop")) : t("ooo.off");
      // Cancel / decline the meetings in the period, once, when turning on.
      if (enabled && o.cancelMeetings && o.from && o.until) {
        const n = await tools.oooClearMeetings(o.from, o.until);
        note += " " + t("ooo.cleared", { count: n });
      }
      setMsg(note);
    } catch (e) {
      setMsg(String(e));
    } finally {
      setBusy(false);
    }
  };

  const opts: [keyof OutOfOffice | null, string, string, boolean][] = [
    ["blockCalendar", t("ooo.opt.block"), t("ooo.opt.blockSub"), true],
    ["declineInvites", t("ooo.opt.decline"), t("ooo.opt.declineSub"), true],
    ["cancelMeetings", t("ooo.opt.cancel"), t("ooo.opt.cancelSub"), true],
    ["pauseNotifications", t("ooo.opt.pause"), t("ooo.opt.pauseSub"), true],
  ];

  return (
    <div className="tl-ooo">
      <div className="tl-ooo-main">
        <div className="tl-ooo-head">
          <div>
            <div className="rk-settings-h">{t("ooo.title")}</div>
            <div className="mk-muted">{t("ooo.sub")}</div>
          </div>
          <span className="mk-muted">{o.enabled ? t("ooo.on") : t("ooo.offLabel")}</span>
          <button type="button" className="tl-toggle tl-toggle-lg" role="switch" aria-checked={o.enabled} aria-label={t("ooo.title")} disabled={busy} onClick={() => void save(!o.enabled)} />
        </div>
        <div className="tl-ooo-dates">
          <div className="field">
            <label htmlFor="oo-from">{t("ooo.from")}</label>
            <input id="oo-from" className="input" type="datetime-local" value={toLocal(o.from)} onChange={(e) => setO({ ...o, from: fromLocal(e.target.value) })} />
          </div>
          <div className="field">
            <label htmlFor="oo-until">{t("ooo.until")}</label>
            <input id="oo-until" className="input" type="datetime-local" value={toLocal(o.until)} onChange={(e) => setO({ ...o, until: fromLocal(e.target.value) })} />
          </div>
          <div className="field">
            <label>{t("ooo.applyTo")}</label>
            <div className="seg">
              <label className="seg-opt">
                <input type="radio" name="oo-acc" checked={o.accounts.length === 0} onChange={() => setO({ ...o, accounts: [] })} />
                {t("ooo.allAccounts", { count: accounts.length, n: accounts.length })}
              </label>
              <label className="seg-opt">
                <input type="radio" name="oo-acc" checked={o.accounts.length > 0} onChange={() => setO({ ...o, accounts: accounts.slice(0, 1).map((a) => a.id) })} />
                {t("ooo.choose")}
              </label>
            </div>
          </div>
        </div>
        {o.accounts.length > 0 && (
          <div className="tl-checks">
            {accounts.map((a) => (
              <label key={a.id} className="ck-check">
                <input type="checkbox" checked={o.accounts.includes(a.id)} onChange={(e) => setO({ ...o, accounts: e.target.checked ? [...o.accounts, a.id] : o.accounts.filter((x) => x !== a.id) })} />
                {a.email}
              </label>
            ))}
          </div>
        )}
        <div className="field">
          <label>{t("ooo.inside", { domain })}</label>
          <RichBox html={o.internalHtml} onChange={(h) => setO({ ...o, internalHtml: h })} label={t("ooo.inside", { domain })} />
        </div>
        <div className="tl-ooo-ext">
          <div className="field">
            <label>{t("ooo.outside")}</label>
            <div className="seg">
              {(["none", "contacts", "everyone"] as const).map((x) => (
                <label key={x} className="seg-opt">
                  <input type="radio" name="oo-ext" checked={o.external === x} onChange={() => setO({ ...o, external: x })} />
                  {t(`ooo.ext.${x}`)}
                </label>
              ))}
            </div>
          </div>
          <span className="mk-muted tl-ooo-note">
            <button type="button" className="mk-link" onClick={() => setSepExt((v) => !v)}>
              {sepExt ? t("ooo.sameMessage") : t("ooo.separate")}
            </button>{" "}
            · {t("ooo.once", { n: o.days })}
          </span>
        </div>
        {sepExt && o.external !== "none" && <RichBox html={o.externalHtml} onChange={(h) => setO({ ...o, externalHtml: h })} label={t("ooo.outside")} />}
        <div className="tl-ooo-opts">
          {opts.map(([key, label, sub, ready], i) => (
            <label key={i} className="tl-opt" data-disabled={!ready}>
              <input type="checkbox" disabled={!ready} checked={key ? Boolean(o[key]) && ready : false} onChange={(e) => key && setO({ ...o, [key]: e.target.checked })} />
              <span>
                <span>{label}</span>
                <span className="mk-muted">{sub}</span>
              </span>
            </label>
          ))}
          <label className="tl-opt">
            <input type="checkbox" checked={!!o.forwardUrgentTo} onChange={(e) => setO({ ...o, forwardUrgentTo: e.target.checked ? "@" : "" })} />
            <span>
              <span>{t("ooo.opt.forward")}</span>
              {o.forwardUrgentTo ? (
                <input className="input tl-fwd" type="email" value={o.forwardUrgentTo === "@" ? "" : o.forwardUrgentTo} placeholder="radu.popa@example.com" onChange={(e) => setO({ ...o, forwardUrgentTo: e.target.value || "@" })} aria-label={t("ooo.opt.forward")} />
              ) : (
                <span className="mk-muted">{t("ooo.opt.forwardSub")}</span>
              )}
            </span>
          </label>
        </div>
        {msg && <div className="mk-help">{msg}</div>}
        <div className="tl-actions">
          {o.enabled ? (
            <>
              <button type="button" className="btn btn-primary" disabled={busy} onClick={() => void save(true)}>
                {t("ooo.saveChanges")}
              </button>
              <button type="button" className="btn btn-secondary" disabled={busy} onClick={() => void save(false)}>
                {t("ooo.turnOff")}
              </button>
            </>
          ) : (
            <button type="button" className="btn btn-primary" disabled={busy || !plain} onClick={() => void save(true)}>
              {t("ooo.turnOn")}
            </button>
          )}
        </div>
      </div>
      <aside className="tl-ooo-side">
        <div>
          <div className="rk-label tl-side-label">{t("ooo.preview")}</div>
          <div className="tl-preview">
            <div className="mk-muted">
              {t("mail.compose.to")}: <span className="tl-chip">{me?.displayName || me?.email}</span>
            </div>
            <div className="tl-preview-line">
              <i className="ph ph-airplane-tilt" />
              {o.until ? t("ooo.previewLine", { name: (me?.displayName || "").split(" ")[0] || t("mail.you"), until: untilLabel }) : plain.slice(0, 90)}
            </div>
          </div>
        </div>
        <div>
          <div className="rk-label tl-side-label">{t("ooo.howRuns")}</div>
          {accounts.map((a) => {
            const s = status.find((x) => x.accountId === a.id);
            const server = s?.mode === "server";
            return (
              <div key={a.id} className="tl-acc">
                <span className="mk-mono">{MONO[a.provider] ?? a.email.slice(0, 2).toUpperCase()}</span>
                <div className="tl-acc-main">
                  <div>{a.email}</div>
                  <div className="mk-muted">{s ? (server ? t("ooo.sieveVacation") : t("ooo.desktopReplies")) : t("ooo.notYet")}</div>
                </div>
                <i className={`ph ${server ? "ph-cloud-check" : "ph-desktop"}`} data-server={server} />
              </div>
            );
          })}
        </div>
        <div className="mk-muted tl-ooo-fine">{t("ooo.fine")}</div>
      </aside>
    </div>
  );
}
