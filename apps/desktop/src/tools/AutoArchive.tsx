import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { invoke } from "@tauri-apps/api/core";
import { live, mail } from "../mail/api";

interface AutoArchive { enabled: boolean; days: number; folders: string[]; keepFlagged: boolean; lastRun: number | null; target?: string | null }

const demo: AutoArchive = { enabled: true, days: 180, folders: ["inbox"], keepFlagged: true, lastRun: null };

/** Auto-archive rules (design 5i): old mail moves to each account's Archive folder. */
export function AutoArchiveBox() {
  const { t } = useTranslation();
  const [a, setA] = useState<AutoArchive | null>(null);
  const [count, setCount] = useState<number | null>(null);
  const [msg, setMsg] = useState<string | null>(null);
  const [archives, setArchives] = useState<[string, string, number][]>([]);
  useEffect(() => {
    void mail.archives().then(setArchives);
  }, []);

  useEffect(() => {
    void (live ? invoke<AutoArchive>("aa_get") : Promise.resolve(demo)).then((x) => {
      setA(x);
      void save(x);
    });
  }, []); // eslint-disable-line react-hooks/exhaustive-deps

  const save = async (x: AutoArchive) => {
    setA(x);
    setCount(live ? await invoke<number>("aa_set", { settings: x }) : 1240);
  };
  if (!a) return null;
  const toggle = (role: string, on: boolean) => void save({ ...a, folders: on ? [...a.folders, role] : a.folders.filter((f) => f !== role) });

  return (
    <div>
      <div className="rk-label tl-side-label">{t("autoarchive.title")}</div>
      <div className="tl-aa">
        <div className="tl-aa-row">
          <span className="tl-aa-k">{t("autoarchive.older")}</span>
          <select className="input" value={a.days} onChange={(e) => void save({ ...a, days: Number(e.target.value) })} aria-label={t("autoarchive.older")}>
            {[30, 90, 180, 365, 730].map((d) => (
              <option key={d} value={d}>
                {t(`autoarchive.days.${d}`)}
              </option>
            ))}
          </select>
        </div>
        <div className="tl-aa-row">
          <span className="tl-aa-k">{t("autoarchive.from")}</span>
          <span className="tl-checks">
            {["inbox", "sent"].map((r) => (
              <label key={r} className="ck-check">
                <input type="checkbox" checked={a.folders.includes(r)} onChange={(e) => toggle(r, e.target.checked)} />
                {t(`mail.folders.${r}`)}
              </label>
            ))}
          </span>
        </div>
        <div className="tl-aa-row">
          <span className="tl-aa-k">{t("autoarchive.moveTo")}</span>
          <select className="input" value={a.target ?? ""} onChange={(e) => void save({ ...a, target: e.target.value || null })} aria-label={t("autoarchive.moveTo")}>
            <option value="">{t("autoarchive.moveToValue")}</option>
            {archives.map(([id, n]) => (
              <option key={id} value={id}>
                {t("autoarchive.toArchive", { name: n })}
              </option>
            ))}
          </select>
        </div>
        <label className="ck-check">
          <input type="checkbox" checked={a.keepFlagged} onChange={(e) => void save({ ...a, keepFlagged: e.target.checked })} />
          {t("autoarchive.keep")}
        </label>
        <label className="ck-check">
          <input type="checkbox" checked={a.enabled} onChange={(e) => void save({ ...a, enabled: e.target.checked })} />
          {t("autoarchive.on")}
        </label>
        <div className="tl-actions">
          <button
            type="button"
            className="btn btn-secondary"
            disabled={!live || !count}
            onClick={async () => {
              const n = await invoke<number>("aa_run");
              setMsg(t("autoarchive.ran", { n }));
              void save(a);
            }}
          >
            {t("autoarchive.runNow", { n: count ?? "…" })}
          </button>
          {msg && <span className="mk-muted">{msg}</span>}
        </div>
      </div>
    </div>
  );
}
