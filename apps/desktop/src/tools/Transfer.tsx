import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { open, save } from "@tauri-apps/plugin-dialog";
import { live, mail, onMailChanged, type Account } from "../mail/api";
import { tools, type RkaCheck } from "./api";
import { RkaSearch } from "./Retention";

const NEW = "__new__";

/**
 * Keep years of mail: copy or move a whole mailbox (read from the server, not just what this
 * computer holds) into a local archive or another account; export archives to .rka and check them.
 */
export function TransferBox() {
  const { t } = useTranslation();
  const [accounts, setAccounts] = useState<Account[]>([]);
  const [source, setSource] = useState("");
  const [dest, setDest] = useState(NEW);
  const [name, setName] = useState("");
  const [before, setBefore] = useState("");
  const [under, setUnder] = useState("");
  const [trash, setTrash] = useState(false);
  const [remove, setRemove] = useState(false);
  const [confirm, setConfirm] = useState(false);
  const [msg, setMsg] = useState<{ text: string; error?: boolean } | null>(null);
  const [check, setCheck] = useState<{ file: string; r: RkaCheck } | null>(null);
  const [busy, setBusy] = useState(false);

  const load = () =>
    void mail.allAccounts().then((a) => {
      setAccounts(a);
      setSource((s) => s || a.find((x) => x.protocol !== "local")?.id || a[0]?.id || "");
    });
  useEffect(() => {
    load();
    return onMailChanged((k) => k === "accounts" && load());
  }, []);

  const src = accounts.find((a) => a.id === source);
  const local = (a?: Account) => a?.protocol === "local" || a?.protocol === "pop3";
  const label = (a: Account) => (a.protocol === "local" ? `${a.email} · ${t("data.transfer.archive")}` : a.email);
  const defaultName = src ? `${src.email.split("@")[0]} ${before ? `– ${before.slice(0, 4)}` : ""}`.trim() : "";

  const start = async () => {
    setConfirm(false);
    setMsg(null);
    try {
      const beforeTs = before ? Math.floor(new Date(`${before}T00:00:00`).getTime() / 1000) : null;
      await tools.transferStart({
        source,
        dest: dest === NEW ? null : dest,
        newArchive: dest === NEW ? name.trim() || defaultName : null,
        under: under.trim() || null,
        before: beforeTs,
        remove,
        includeTrash: trash,
      });
      setMsg({ text: t("data.transfer.started") });
    } catch (e) {
      setMsg({ text: String(e), error: true });
    }
  };

  const exportRka = async (a: Account) => {
    const p = await save({ defaultPath: `${a.email.replace(/[\/:*?"<>|]/g, "_")}.rka`, filters: [{ name: "Clear archive", extensions: ["rka"] }] });
    if (!p) return;
    setBusy(true);
    setMsg({ text: t("data.exporting") });
    try {
      const n = await tools.exportAccountRka(a.id, p);
      setMsg({ text: t("data.transfer.exported", { n: n.toLocaleString("en-GB") }) });
    } catch (e) {
      setMsg({ text: String(e), error: true });
    } finally {
      setBusy(false);
    }
  };

  const verify = async () => {
    const p = await open({ multiple: false, filters: [{ name: "Clear archive", extensions: ["rka"] }] });
    if (!p || Array.isArray(p)) return;
    setBusy(true);
    setCheck(null);
    try {
      setCheck({ file: p.split(/[\\/]/).pop() ?? p, r: await tools.rkaVerify(p) });
    } catch (e) {
      setMsg({ text: String(e), error: true });
    } finally {
      setBusy(false);
    }
  };

  const archives = accounts.filter(local);
  return (
    <div>
      <div className="rk-label tl-side-label">{t("data.transfer.title")}</div>
      <div className="tl-aa tl-transfer">
        <div className="mk-help">{t("data.transfer.intro")}</div>
        <div className="tl-transfer-grid">
          <label htmlFor="tr-src">{t("data.transfer.from")}</label>
          <select id="tr-src" className="input" value={source} onChange={(e) => setSource(e.target.value)}>
            {accounts.map((a) => (
              <option key={a.id} value={a.id}>
                {label(a)}
              </option>
            ))}
          </select>
          <label htmlFor="tr-dest">{t("data.transfer.to")}</label>
          <select id="tr-dest" className="input" value={dest} onChange={(e) => setDest(e.target.value)}>
            <option value={NEW}>{t("data.transfer.newArchive")}</option>
            {accounts
              .filter((a) => a.id !== source)
              .map((a) => (
                <option key={a.id} value={a.id}>
                  {label(a)}
                </option>
              ))}
          </select>
          {dest === NEW && (
            <>
              <label htmlFor="tr-name">{t("data.transfer.archiveName")}</label>
              <input id="tr-name" className="input" placeholder={defaultName} value={name} onChange={(e) => setName(e.target.value)} />
            </>
          )}
          <label htmlFor="tr-before">{t("data.transfer.before")}</label>
          <input id="tr-before" className="input" type="date" value={before} onChange={(e) => setBefore(e.target.value)} />
          <label htmlFor="tr-under">{t("data.transfer.under")}</label>
          <input id="tr-under" className="input" placeholder={t("data.transfer.underHint")} value={under} onChange={(e) => setUnder(e.target.value)} />
        </div>
        <div className="tl-checks">
          <label className="ck-check">
            <input type="checkbox" checked={trash} onChange={(e) => setTrash(e.target.checked)} />
            {t("data.transfer.trash")}
          </label>
          <label className="ck-check">
            <input type="checkbox" checked={remove} onChange={(e) => setRemove(e.target.checked)} />
            {t("data.transfer.remove")}
          </label>
        </div>
        {remove && <div className="mk-help mk-warn">{t("data.transfer.removeHint")}</div>}
        <div className="tl-actions">
          {confirm ? (
            <>
              <span className="mk-c-error">{t("data.transfer.confirm", { from: src?.email ?? "" })}</span>
              <button type="button" className="btn btn-danger" onClick={() => void start()}>
                {t("data.transfer.move")}
              </button>
              <button type="button" className="btn btn-ghost" onClick={() => setConfirm(false)}>
                {t("common.cancel")}
              </button>
            </>
          ) : (
            <button type="button" className="btn btn-primary" disabled={!live || !source} onClick={() => (remove ? setConfirm(true) : void start())}>
              <i className={`ph ${remove ? "ph-arrow-square-right" : "ph-copy"}`} />
              {remove ? t("data.transfer.move") : t("data.transfer.copy")}
            </button>
          )}
        </div>
        <div className="mk-help">{t("data.transfer.progress")}</div>

        <div className="tl-transfer-sep" />
        <div className="tl-store-name">{t("data.transfer.files")}</div>
        <div className="mk-help">{t("data.transfer.filesIntro")}</div>
        {archives.map((a) => (
          <div key={a.id} className="tl-aa-row">
            <i className={`ph ${a.protocol === "local" ? "ph-archive-box" : "ph-download-simple"}`} />
            <span className="tl-aa-k">{a.email}</span>
            <button type="button" className="btn btn-secondary" disabled={!live || busy} onClick={() => void exportRka(a)}>
              <i className="ph ph-export" /> .rka
            </button>
          </div>
        ))}
        <div className="tl-actions">
          <button type="button" className="btn btn-secondary" disabled={!live || busy} onClick={() => void verify()}>
            <i className="ph ph-seal-check" />
            {t("data.transfer.verify")}
          </button>
        </div>
        <RkaSearch />
        {check && (
          <div className="mk-help" data-ok={check.r.verifiable && check.r.manifestOk && check.r.damaged.length === 0}>
            <b>{check.file}</b>{" "}
            {!check.r.verifiable
              ? t("data.transfer.verifyOld", { count: check.r.count })
              : check.r.damaged.length === 0 && check.r.manifestOk
                ? t("data.transfer.verifyOk", { count: check.r.count })
                : t("data.transfer.verifyBad", { count: check.r.count, bad: check.r.damaged.length })}
            {!check.r.manifestOk && check.r.verifiable && <div className="mk-c-error">{t("data.transfer.manifestBad")}</div>}
            {check.r.damaged.slice(0, 5).map(([f, s, d]) => (
              <div key={`${f}${s}${d}`} className="mk-c-error">
                {f} · {s || t("mail.noSubject")} · {d ? new Date(d * 1000).toLocaleDateString("en-GB") : ""}
              </div>
            ))}
          </div>
        )}
        {msg && <div className={msg.error ? "mk-c-error" : "mk-help"}>{msg.text}</div>}
      </div>
    </div>
  );
}
