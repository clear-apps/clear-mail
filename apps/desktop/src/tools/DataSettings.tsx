import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { open, save } from "@tauri-apps/plugin-dialog";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { live, mail, type Account, type Folder } from "../mail/api";
import { fileSize } from "../mail/format";
import { tools, type ImportJob } from "./api";
import { AutoArchiveBox } from "./AutoArchive";
import { ArchivesBox } from "./Archives";
import { TransferBox } from "./Transfer";
import { RetentionBox } from "./Retention";

const EXT = ["pst", "ost", "mbox", "mbx", "eml", "msg", "oft", "olm", "ics", "vcf", "csv", "rka"];

/** Local data & import (design 5i). */
export function DataSettings() {
  const { t } = useTranslation();
  const [jobs, setJobs] = useState<ImportJob[]>([]);
  const [accounts, setAccounts] = useState<Account[]>([]);
  const [folders, setFolders] = useState<Folder[]>([]);
  const [target, setTarget] = useState<string | null>(null);
  const [skip, setSkip] = useState(true);
  const [storage, setStorage] = useState<[number, string] | null>(null);
  const [exportSel, setExportSel] = useState<string | null>(null);
  const [exporting, setExporting] = useState(false);
  const [over, setOver] = useState(false);
  const [msg, setMsg] = useState<string | null>(null);

  useEffect(() => {
    void Promise.all([mail.accounts(), mail.folders(), tools.storage(), tools.importJobs()]).then(([a, f, s, j]) => {
      setAccounts(a);
      setFolders(f);
      setStorage(s);
      setJobs(j);
      setTarget((x) => x ?? a[0]?.id ?? null);
      setExportSel((x) => x ?? (a[0] ? `a:${a[0].id}` : null));
    });
    const id = window.setInterval(() => void tools.importJobs().then(setJobs), 1000);
    return () => window.clearInterval(id);
  }, []);

  const start = async (paths: string[]) => {
    setMsg(null);
    for (const p of paths) {
      try {
        await tools.importStart(p, target, skip);
      } catch (e) {
        setMsg(String(e));
      }
    }
    setJobs(await tools.importJobs());
  };

  // Drag & drop from the file manager (Tauri gives real paths).
  useEffect(() => {
    if (!live) return;
    let off: (() => void) | undefined;
    void getCurrentWebview()
      .onDragDropEvent((e) => {
        if (e.payload.type === "over") setOver(true);
        else if (e.payload.type === "leave") setOver(false);
        else if (e.payload.type === "drop") {
          setOver(false);
          void start(e.payload.paths);
        }
      })
      .then((u) => (off = u));
    return () => off?.();
  }); // eslint-disable-line react-hooks/exhaustive-deps

  return (
    <div className="tl-data">
      <div className="tl-data-left">
        <div className="rk-settings-h">{t("data.local")}</div>
        <div className="tl-store">
          <div className="tl-store-head">
            <i className="ph ph-database" />
            <div>
              <div className="tl-store-name">{t("data.cache")}</div>
              <div className="mk-muted">{t("data.cacheLike")}</div>
            </div>
            <span>{storage ? fileSize(storage[0]) : "…"}</span>
          </div>
          <div className="tl-store-desc">{t("data.cacheDesc")}</div>
          <div className="mk-tags">
            {["SQLite", "FTS5", ".eml", t("data.rebuildable")].map((x) => (
              <span key={x} className="tag tag-neutral">
                {x}
              </span>
            ))}
          </div>
          {storage && <div className="mk-muted tl-path">{storage[1]}</div>}
        </div>
        <div className="tl-store">
          <div className="tl-store-head">
            <i className="ph ph-archive-box" />
            <div>
              <div className="tl-store-name">{t("data.archive")}</div>
              <div className="mk-muted">{t("data.archiveLike")}</div>
            </div>
          </div>
          <div className="tl-store-desc">{t("data.archiveDesc")}</div>
          <div className="mk-tags">
            {[".rka", "SQLite + .eml", t("data.portable"), "→ MBOX"].map((x) => (
              <span key={x} className="tag tag-neutral">
                {x}
              </span>
            ))}
          </div>
        </div>
        <ArchivesBox />
        <TransferBox />
        <RetentionBox />
        <AutoArchiveBox />
        <div>
          <div className="rk-label tl-side-label">{t("data.export")}</div>
          <div className="mk-muted tl-hint">{t("data.exportHint")}</div>
          <div className="tl-export">
            <select className="input" value={exportSel ?? ""} onChange={(e) => setExportSel(e.target.value)} aria-label={t("data.folder")}>
              <option value="p:items">{t("data.exportItems")}</option>
              {accounts.map((a) => (
                <optgroup key={a.id} label={a.email}>
                  <option value={`a:${a.id}`}>{t("data.wholeAccount", { name: a.email })}</option>
                  {folders
                    .filter((f) => f.accountId === a.id && f.role !== "all" && f.role !== "flagged")
                    .map((f) => (
                      <option key={f.id} value={`f:${f.id}`}>
                        {f.role ? t(`mail.folders.${f.role}`, { defaultValue: f.name }) : f.path}
                      </option>
                    ))}
                </optgroup>
              ))}
            </select>
            <button
              type="button"
              className="btn btn-secondary"
              disabled={!exportSel || !live || exporting}
              onClick={async () => {
                if (!exportSel) return;
                const [kind, id] = [exportSel.slice(0, 1), exportSel.slice(2)];
                const acc = kind === "a" ? accounts.find((x) => x.id === id) : undefined;
                const f = kind === "f" ? folders.find((x) => x.id === Number(id)) : undefined;
                const items = kind === "p";
                const base = (items ? t("data.exportItemsFile") : (acc?.email ?? f?.name ?? "export")).replace(/[\/:*?"<>|]/g, "_");
                const pst = { name: "Outlook data file", extensions: ["pst"] };
                const filters = acc || items ? [pst] : [pst, { name: "Clear archive", extensions: ["rka"] }, { name: "MBOX", extensions: ["mbox"] }];
                const p = await save({ defaultPath: `${base}.pst`, filters });
                if (!p) return;
                setMsg(t("data.exporting"));
                setExporting(true);
                try {
                  const n = items ? await tools.exportItemsPst(p) : acc ? await tools.exportAccountPst(acc.id, p) : await tools.exportFolder(Number(id), p);
                  setMsg(t("data.exported", { n }));
                } catch (e) {
                  setMsg(String(e));
                } finally {
                  setExporting(false);
                }
              }}
            >
              <i className="ph ph-export" />
              {t("data.exportBtn")}
            </button>
          </div>
          {(() => {
            const acc = exportSel?.startsWith("a:") ? accounts.find((x) => x.id === exportSel.slice(2)) : undefined;
            return acc && acc.protocol !== "local" && acc.protocol !== "pop3" ? <div className="mk-help mk-warn">{t("data.transfer.partialExport")}</div> : null;
          })()}
        </div>
      </div>

      <div className="tl-data-right">
        <div className="rk-settings-h">{t("data.import")}</div>
        <div className="tl-drop" data-over={over}>
          <i className="ph ph-file-arrow-down" />
          <div className="tl-drop-text">
            <div>{t("data.drop")}</div>
            <div className="mk-muted">.pst · .ost · .mbox · .eml · Maildir · .ics · .vcf · .csv · .rka</div>
          </div>
          <button
            type="button"
            className="btn btn-secondary"
            disabled={!live}
            onClick={async () => {
              const p = await open({ multiple: true, filters: [{ name: t("data.supported"), extensions: EXT }] });
              if (p) void start(Array.isArray(p) ? p : [p]);
            }}
          >
            {t("data.browse")}
          </button>
        </div>
        {jobs.map((j) => {
          const pct = j.status === "done" ? 100 : null;
          return (
            <div key={j.id} className="tl-job">
              <div className="tl-job-head">
                <i className="ph ph-file-archive" />
                <div className="tl-job-main">
                  <div className="tl-store-name">{j.file}</div>
                  <div className="mk-muted">
                    {fileSize(j.size)} · {t(`data.kind.${j.kind}`, { defaultValue: j.kind.toUpperCase() })}
                    {j.target === "calendar" ? ` → ${t("apps.calendar")}` : j.target === "contacts" ? ` → ${t("apps.contacts")}` : ` → ${accounts.find((a) => a.id === j.target)?.email ?? j.target}`}
                  </div>
                </div>
                <span className="tl-job-state" data-status={j.status}>
                  {j.status === "running" ? t("data.running", { n: j.done.toLocaleString("en-GB") }) : t(`data.status.${j.status}`)}
                </span>
                {j.status === "running" && (
                  <button type="button" className="mk-icon" title={t("common.cancel")} onClick={() => void tools.importCancel(j.id)}>
                    <i className="ph ph-x" />
                  </button>
                )}
              </div>
              <div className="tl-bar">
                <div style={{ width: pct != null ? "100%" : undefined }} data-indeterminate={j.status === "running"} />
              </div>
              {j.folders.slice(0, 8).map(([f, n]) => (
                <div key={f} className="tl-job-row">
                  <i className="ph ph-folder-simple" />
                  <span>{f}</span>
                  <span className="mk-muted">{n.toLocaleString("en-GB")}</span>
                </div>
              ))}
              {(j.skipped > 0 || j.failed > 0) && <div className="mk-muted tl-job-note">{t("data.skipped", { s: j.skipped, f: j.failed })}</div>}
              {j.error && <div className="mk-c-error">{j.error}</div>}
            </div>
          );
        })}
        <div className="tl-import-opts">
          <div className="field">
            <label>{t("data.into")}</label>
            <div className="seg">
              {accounts.map((a) => (
                <label key={a.id} className="seg-opt">
                  <input type="radio" name="imp-into" checked={target === a.id} onChange={() => setTarget(a.id)} />
                  {a.email}
                </label>
              ))}
            </div>
          </div>
          <div className="tl-checks">
            <label className="ck-check">
              <input type="checkbox" checked={skip} onChange={(e) => setSkip(e.target.checked)} />
              {t("data.skipDups")}
            </label>
            <span className="ck-check">
              <i className="ph ph-check-square" />
              {t("data.keepFolders")}
            </span>
          </div>
        </div>
        {msg && <div className="mk-help">{msg}</div>}
        <div className="tl-ost">
          <b>{t("data.ostTitle")}</b> {t("data.ostBody")}
        </div>
      </div>
    </div>
  );
}
