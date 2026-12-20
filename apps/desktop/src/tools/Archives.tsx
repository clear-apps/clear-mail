import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { mail, live, onMailChanged } from "../mail/api";

/** Local archives: named stores on this computer (Outlook's archive .pst), encrypted with the rest. */
export function ArchivesBox() {
  const { t } = useTranslation();
  const [list, setList] = useState<[string, string, number][]>([]);
  const [name, setName] = useState("");
  const [confirm, setConfirm] = useState<string | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const load = () => void mail.archives().then(setList);
  useEffect(() => {
    load();
    return onMailChanged((k) => (k === "accounts" || k === "messages") && load());
  }, []);
  const create = async () => {
    setErr(null);
    try {
      await mail.createArchive(name);
      setName("");
      load();
    } catch (e) {
      setErr(String(e));
    }
  };
  return (
    <div>
      <div className="rk-label tl-side-label">{t("data.archives.title")}</div>
      <div className="tl-aa">
        <div className="mk-help">{t("data.archives.intro")}</div>
        {list.map(([id, n, count]) => (
          <div key={id} className="tl-aa-row">
            <i className="ph ph-archive-box" />
            <span className="tl-aa-k">{n}</span>
            <span className="mk-muted">{t("data.archives.count", { count })}</span>
            {confirm === id ? (
              <>
                <span className="mk-c-error">{t("data.archives.confirm")}</span>
                <button
                  type="button"
                  className="btn btn-danger"
                  onClick={async () => {
                    await mail.removeAccount(id);
                    setConfirm(null);
                    load();
                  }}
                >
                  {t("data.archives.delete")}
                </button>
                <button type="button" className="btn btn-ghost" onClick={() => setConfirm(null)}>
                  {t("common.cancel")}
                </button>
              </>
            ) : (
              <button type="button" className="mk-icon" aria-label={t("data.archives.delete")} onClick={() => setConfirm(id)}>
                <i className="ph ph-trash" />
              </button>
            )}
          </div>
        ))}
        <div className="tl-actions">
          <input className="input" placeholder={t("data.archives.newName")} value={name} onChange={(e) => setName(e.target.value)} onKeyDown={(e) => e.key === "Enter" && name.trim() && void create()} aria-label={t("data.archives.newName")} />
          <button type="button" className="btn btn-secondary" disabled={!name.trim() || !live} onClick={() => void create()}>
            {t("data.archives.create")}
          </button>
        </div>
        {err && <div className="mk-c-error">{err}</div>}
        <div className="mk-help">{t("data.archives.how")}</div>
      </div>
    </div>
  );
}
