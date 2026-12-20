import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { invoke } from "@tauri-apps/api/core";
import { save } from "@tauri-apps/plugin-dialog";
import { live, mail, type Account } from "../mail/api";
import { initials } from "../mail/format";
import { cal, type CalendarInfo } from "../calendar/api";

interface Delegate { identifier: string; level: string; rights: string }
interface Info { supported: boolean; delegates: Delegate[]; sharedMailboxes: string[] }

const demoInfo: Info = {
  supported: true,
  delegates: [
    { identifier: "ioana.marin@example.com", level: "editor", rights: "lrswipte" },
    { identifier: "radu.popa@example.com", level: "reviewer", rights: "lrs" },
  ],
  sharedMailboxes: ["Shared Folders/office@example.com", "Shared Folders/invoices@example.com", "Shared Folders/hr@example.com"],
};

/** Delegation, shared mailboxes & calendar sharing (design 5g). */
export function DelegationSettings() {
  const { t } = useTranslation();
  const [accounts, setAccounts] = useState<Account[]>([]);
  const [acc, setAcc] = useState<string>("");
  const [info, setInfo] = useState<Info | null>(null);
  const [cals, setCals] = useState<CalendarInfo[]>([]);
  const [who, setWho] = useState("");
  const [level, setLevel] = useState("reviewer");
  const [busy, setBusy] = useState(false);
  const [published, setPublished] = useState<[number, string, boolean][]>([]);
  const [busyOnly, setBusyOnly] = useState(true);
  const loadPublished = () => (live ? invoke<[number, string, boolean][]>("cal_published").then(setPublished) : Promise.resolve());
  useEffect(() => void loadPublished(), []); // eslint-disable-line react-hooks/exhaustive-deps
  const [msg, setMsg] = useState<string | null>(null);

  useEffect(() => {
    void mail.accounts().then((a) => {
      setAccounts(a);
      setAcc((x) => x || a[0]?.id || "");
    });
    void cal.calendars().then(setCals);
  }, []);
  const load = async (id: string) => {
    setInfo(null);
    setMsg(null);
    try {
      setInfo(live ? await invoke<Info>("deleg_info", { accountId: id }) : demoInfo);
    } catch (e) {
      setMsg(String(e));
      setInfo({ supported: false, delegates: [], sharedMailboxes: [] });
    }
  };
  useEffect(() => {
    if (acc) void load(acc);
  }, [acc]);

  const set = async (user: string, lvl: string | null) => {
    setBusy(true);
    setMsg(null);
    try {
      if (live) await invoke("deleg_set", { accountId: acc, user, level: lvl });
      await load(acc);
      setWho("");
    } catch (e) {
      setMsg(String(e));
    } finally {
      setBusy(false);
    }
  };
  const email = accounts.find((a) => a.id === acc)?.email ?? "";
  const own = cals.filter((c) => !c.shared && c.kind !== "subscription");
  const sharedWithMe = cals.filter((c) => c.shared);

  return (
    <div className="tl-deleg">
      {accounts.length > 1 && (
        <div className="seg tl-deleg-acc">
          {accounts.map((a) => (
            <label key={a.id} className="seg-opt">
              <input type="radio" name="dl-acc" checked={a.id === acc} onChange={() => setAcc(a.id)} />
              {a.email}
            </label>
          ))}
        </div>
      )}
      <section>
        <div className="tl-deleg-head">
          <span className="tl-deleg-title">{t("deleg.delegatesFor", { email })}</span>
        </div>
        {!info ? (
          <div className="mk-muted">{t("mail.loading")}</div>
        ) : !info.supported ? (
          <div className="mk-banner">
            <i className="ph ph-info" />
            <span>{t("deleg.unsupported")}</span>
          </div>
        ) : (
          <div className="tl-deleg-grid">
            {[t("deleg.col.person"), t("deleg.col.mail"), t("deleg.col.calendar"), t("deleg.col.rights"), ""].map((h, i) => (
              <span key={i} className="tl-deleg-h">
                {h}
              </span>
            ))}
            {info.delegates.map((d) => [
              <div key={`${d.identifier}-n`} className="tl-deleg-who">
                <span className="ck-att-ini">{initials({ name: "", email: d.identifier })}</span>
                {d.identifier}
              </div>,
              <div key={`${d.identifier}-m`}>
                <select className="input tl-deleg-sel" value={d.level} disabled={busy} onChange={(e) => void set(d.identifier, e.target.value)} aria-label={t("deleg.col.mail")}>
                  {["reviewer", "editor", "full"].map((l) => (
                    <option key={l} value={l}>
                      {t(`deleg.level.${l}`)}
                    </option>
                  ))}
                  {d.level === "custom" && <option value="custom">{t("deleg.level.custom")}</option>}
                </select>
              </div>,
              <div key={`${d.identifier}-c`} className="mk-muted">
                {t("deleg.calendarServer")}
              </div>,
              <div key={`${d.identifier}-r`} className="mk-muted tl-mono">
                {d.rights}
              </div>,
              <button key={`${d.identifier}-x`} type="button" className="mk-icon" title={t("deleg.remove")} disabled={busy} onClick={() => void set(d.identifier, null)}>
                <i className="ph ph-x" />
              </button>,
            ])}
            {info.delegates.length === 0 && <div className="mk-muted tl-deleg-empty">{t("deleg.none")}</div>}
          </div>
        )}
        {info?.supported && (
          <div className="tl-deleg-add">
            <input className="input" type="email" placeholder={t("deleg.addPh")} value={who} onChange={(e) => setWho(e.target.value)} aria-label={t("deleg.add")} />
            <select className="input tl-deleg-sel" value={level} onChange={(e) => setLevel(e.target.value)} aria-label={t("deleg.col.mail")}>
              {["reviewer", "editor", "full"].map((l) => (
                <option key={l} value={l}>
                  {t(`deleg.level.${l}`)}
                </option>
              ))}
            </select>
            <button type="button" className="btn btn-secondary" disabled={busy || !who.trim()} onClick={() => void set(who.trim(), level)}>
              <i className="ph ph-user-plus" />
              {t("deleg.add")}
            </button>
          </div>
        )}
        <div className="mk-help">{t("deleg.levelsHelp")}</div>
        {msg && <div className="mk-c-error">{msg}</div>}
      </section>

      <section>
        <div className="tl-deleg-head">
          <span className="tl-deleg-title">{t("deleg.shared")}</span>
          <span className="mk-muted">{t("deleg.sharedHint")}</span>
        </div>
        <div className="tl-boxes">
          {(info?.sharedMailboxes ?? []).map((b) => (
            <div key={b} className="tl-box">
              <div className="tl-box-name">
                <i className="ph ph-users-three" />
                {b.split("/").slice(1).join("/") || b}
              </div>
              <div className="mk-muted">{b}</div>
            </div>
          ))}
          {info && info.sharedMailboxes.length === 0 && <div className="mk-muted">{t("deleg.noShared")}</div>}
        </div>
      </section>

      <section>
        <div className="tl-deleg-head">
          <span className="tl-deleg-title">{t("deleg.calendars")}</span>
        </div>
        <div className="tl-cal-share">
          {own.map((c) => (
            <div key={c.id} className="tl-cal-row">
              <span className="ck-cal-box" style={{ borderColor: c.color, background: `color-mix(in srgb, ${c.color} 22%, transparent)` }} />
              <span className="tl-cal-name">{c.name}</span>
              <span className="mk-muted">{c.kind === "caldav" || c.kind === "graph" ? t("deleg.calServer") : t("deleg.calLocal")}</span>
              {(() => {
                const pub = published.find((x) => x[0] === c.id);
                return pub ? (
                  <>
                    <span className="mk-muted tl-pub-path" title={pub[1]}>
                      {pub[2] ? t("deleg.publishedBusy") : t("deleg.publishedFull")} · {pub[1].split(/[\\/]/).pop()}
                    </span>
                    <button
                      type="button"
                      className="btn btn-ghost"
                      onClick={async () => {
                        await invoke("cal_publish", { calendarId: c.id, path: null, busyOnly: false });
                        void loadPublished();
                      }}
                    >
                      {t("deleg.unpublish")}
                    </button>
                  </>
                ) : (
                  <>
                    <label className="ck-check tl-pub-busy">
                      <input type="checkbox" checked={busyOnly} onChange={(e) => setBusyOnly(e.target.checked)} />
                      {t("deleg.busyOnly")}
                    </label>
                    <button
                      type="button"
                      className="btn btn-ghost"
                      disabled={!live}
                      title={t("deleg.publishTip")}
                      onClick={async () => {
                        const p = await save({ defaultPath: `${c.name}.ics`, filters: [{ name: "iCalendar", extensions: ["ics"] }] });
                        if (p) {
                          await invoke("cal_publish", { calendarId: c.id, path: p, busyOnly });
                          setMsg(t("deleg.published"));
                          void loadPublished();
                        }
                      }}
                    >
                      <i className="ph ph-link" />
                      {t("deleg.publish")}
                    </button>
                  </>
                );
              })()}
            </div>
          ))}
        </div>
        <div className="mk-help">{t("deleg.calHelp", { n: sharedWithMe.length })}</div>
      </section>
    </div>
  );
}
