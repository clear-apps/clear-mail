import { invoke } from "@tauri-apps/api/core";
import { open, save } from "@tauri-apps/plugin-dialog";
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { live, mail, onMailChanged, type Account } from "../mail/api";

export interface Retention { hold: boolean; reason: string; since: number | null; keepYears: number }
export interface RkaHit { id: number; folder: string; subject: string; sender: string; date: number; inBody: boolean }

function call<T>(cmd: string, args: Record<string, unknown>, fallback: () => T): Promise<T> {
  return live ? invoke<T>(cmd, args) : Promise.resolve(fallback());
}

export const retention = {
  get: (accountId: string) => call<Retention>("retention_get", { accountId }, () => ({ hold: false, reason: "", since: null, keepYears: 0 })),
  set: (accountId: string, value: Retention) => call<void>("retention_set", { accountId, value }, () => undefined),
  search: (path: string, query: string) => call<RkaHit[]>("rka_search", { path, query }, () => []),
  extract: (path: string, id: number, dest: string) => call<string>("rka_extract", { path, id, dest }, () => ""),
  openMessage: (path: string, id: number) => call<void>("rka_open", { path, id }, () => undefined),
};

/** Legal hold and minimum retention per mailbox / archive (lawyers, accountants). */
export function RetentionBox() {
  const { t } = useTranslation();
  const [accounts, setAccounts] = useState<Account[]>([]);
  const [values, setValues] = useState<Record<string, Retention>>({});
  const [msg, setMsg] = useState<string | null>(null);
  const load = async () => {
    const a = (await mail.allAccounts()).filter((x) => x.protocol !== "dav");
    setAccounts(a);
    const v: Record<string, Retention> = {};
    for (const x of a) v[x.id] = await retention.get(x.id);
    setValues(v);
  };
  useEffect(() => {
    void load();
    return onMailChanged((k) => k === "accounts" && void load());
  }, []);
  const put = async (id: string, r: Retention) => {
    setValues((v) => ({ ...v, [id]: r }));
    try {
      await retention.set(id, r);
      setMsg(null);
    } catch (e) {
      setMsg(String(e));
    }
  };
  return (
    <div>
      <div className="rk-label tl-side-label">{t("data.retention.title")}</div>
      <div className="tl-aa">
        <div className="mk-help">{t("data.retention.intro")}</div>
        {accounts.map((a) => {
          const r = values[a.id];
          if (!r) return null;
          return (
            <div key={a.id} className="tl-ret">
              <div className="tl-aa-row">
                <i className={`ph ${a.protocol === "local" ? "ph-archive-box" : "ph-at"}`} />
                <span className="tl-aa-k">{a.email}</span>
                <select className="input tl-ret-years" value={r.keepYears} aria-label={t("data.retention.keep")} onChange={(e) => void put(a.id, { ...r, keepYears: Number(e.target.value) })}>
                  {[0, 1, 3, 5, 7, 10].map((y) => (
                    <option key={y} value={y}>
                      {y === 0 ? t("data.retention.noMinimum") : t("data.retention.years", { count: y })}
                    </option>
                  ))}
                </select>
                <label className="ck-check tl-ret-hold">
                  <input type="checkbox" checked={r.hold} disabled={!live} onChange={(e) => void put(a.id, { ...r, hold: e.target.checked })} />
                  <i className="ph ph-lock-key" /> {t("data.retention.hold")}
                </label>
              </div>
              {r.hold && (
                <div className="tl-ret-reason">
                  <input className="input" placeholder={t("data.retention.reasonPh")} value={r.reason} onChange={(e) => setValues((v) => ({ ...v, [a.id]: { ...r, reason: e.target.value } }))} onBlur={() => void put(a.id, r)} aria-label={t("data.retention.reason")} />
                  {r.since && <span className="mk-muted">{t("data.retention.since", { when: new Date(r.since * 1000).toLocaleDateString("en-GB") })}</span>}
                </div>
              )}
            </div>
          );
        })}
        {msg && <div className="mk-c-error">{msg}</div>}
      </div>
    </div>
  );
}

/** Search a .rka archive file without importing it; open or save single messages. */
export function RkaSearch() {
  const { t } = useTranslation();
  const [file, setFile] = useState<string | null>(null);
  const [q, setQ] = useState("");
  const [hits, setHits] = useState<RkaHit[] | null>(null);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const pick = async () => {
    const p = await open({ multiple: false, filters: [{ name: "Clear archive", extensions: ["rka"] }] });
    if (p && !Array.isArray(p)) {
      setFile(p);
      setHits(null);
    }
  };
  const run = async () => {
    if (!file || !q.trim()) return;
    setBusy(true);
    setErr(null);
    try {
      setHits(await retention.search(file, q.trim()));
    } catch (e) {
      setErr(String(e));
    } finally {
      setBusy(false);
    }
  };
  return (
    <div className="tl-rka-search">
      <div className="tl-actions">
        <button type="button" className="btn btn-secondary" disabled={!live} onClick={() => void pick()}>
          <i className="ph ph-magnifying-glass" /> {file ? file.split(/[\\/]/).pop() : t("data.rkaSearch.pick")}
        </button>
      </div>
      {file && (
        <div className="tl-actions">
          <input className="input" placeholder={t("data.rkaSearch.placeholder")} value={q} onChange={(e) => setQ(e.target.value)} onKeyDown={(e) => e.key === "Enter" && void run()} aria-label={t("data.rkaSearch.placeholder")} />
          <button type="button" className="btn btn-primary" disabled={busy || !q.trim()} onClick={() => void run()}>
            {t("data.rkaSearch.search")}
          </button>
        </div>
      )}
      {err && <div className="mk-c-error">{err}</div>}
      {hits && <div className="mk-muted">{t("data.rkaSearch.found", { count: hits.length })}</div>}
      {hits?.map((h) => (
        <div key={h.id} className="tl-rka-hit">
          <div className="tl-rka-main">
            <div className="tl-rka-subject">{h.subject || t("mail.noSubject")}</div>
            <div className="mk-muted">
              {h.sender} · {h.folder} · {h.date ? new Date(h.date * 1000).toLocaleDateString("en-GB") : ""}
              {h.inBody ? ` · ${t("data.rkaSearch.inBody")}` : ""}
            </div>
          </div>
          <button type="button" className="mk-icon" title={t("data.rkaSearch.open")} onClick={() => file && void retention.openMessage(file, h.id).catch((e) => setErr(String(e)))}>
            <i className="ph ph-arrow-square-out" />
          </button>
          <button
            type="button"
            className="mk-icon"
            title={t("data.rkaSearch.save")}
            onClick={async () => {
              const dest = await save({ defaultPath: `${(h.subject || "message").replace(/[\\/:*?"<>|]/g, "_")}.eml`, filters: [{ name: "Email", extensions: ["eml"] }] });
              if (dest && file) await retention.extract(file, h.id, dest);
            }}
          >
            <i className="ph ph-download-simple" />
          </button>
        </div>
      ))}
    </div>
  );
}
