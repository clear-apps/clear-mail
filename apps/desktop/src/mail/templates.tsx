// Message templates (Outlook "My Templates", .oft files) for Compose (REQUIREMENTS M4).
import { invoke } from "@tauri-apps/api/core";
import { open, save } from "@tauri-apps/plugin-dialog";
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { live, type Address } from "./api";

export interface Template { id: string; name: string; subject: string; html: string; to: Address[]; cc: Address[]; attachments: string[] }

let demo: Template[] = [
  { id: "t1", name: "Offer", subject: "Our offer for {{company}}", html: "<p>Hello,</p><p>Please find our offer attached.</p>", to: [], cc: [], attachments: [] },
  { id: "t2", name: "Meeting follow-up", subject: "Follow-up: our meeting", html: "<p>Thank you for your time today. As agreed:</p><ul><li></li></ul>", to: [], cc: [], attachments: [] },
];

function call<T>(cmd: string, args: Record<string, unknown>, fallback: () => T): Promise<T> {
  return live ? invoke<T>(cmd, args) : Promise.resolve(fallback());
}

export const templates = {
  list: () => call<Template[]>("tpl_list", {}, () => demo),
  save: (template: Template) => call<Template>("tpl_save", { template }, () => ((demo = [...demo.filter((x) => x.id !== template.id), template]), template)),
  remove: (id: string) => call<void>("tpl_delete", { id }, () => void (demo = demo.filter((x) => x.id !== id))),
  importFile: (path: string) => call<Template>("tpl_import", { path }, () => demo[0]),
  exportFile: (id: string, dest: string) => call<void>("tpl_export", { id, dest }, () => undefined),
};

/** Compose toolbar menu: insert a template, save the current message as one, import / export .oft. */
export function TemplatesMenu({
  current,
  onInsert,
  onClose,
  onError,
}: {
  current: () => Omit<Template, "id" | "name">;
  onInsert: (t: Template) => void;
  onClose: () => void;
  onError: (e: string) => void;
}) {
  const { t } = useTranslation();
  const [list, setList] = useState<Template[] | null>(null);
  const [naming, setNaming] = useState<string | null>(null);
  const [managing, setManaging] = useState(false);
  const reload = () => void templates.list().then(setList).catch((e) => onError(String(e)));
  useEffect(reload, []);
  const fail = (e: unknown) => onError(String(e));

  return (
    <div className="mk-menu mk-tpl-menu" role="menu" onMouseDown={(e) => e.stopPropagation()} onClick={(e) => e.stopPropagation()}>
      <div className="mk-menu-label">{t("mail.templates.title")}</div>
      {list?.length === 0 && <div className="mk-menu-empty">{t("mail.templates.none")}</div>}
      {list?.map((x) => (
        <div key={x.id} className="mk-tpl-row">
          <button type="button" role="menuitem" className="mk-menu-item" onClick={() => (onInsert(x), onClose())}>
            <i className="ph ph-file-text" />
            <span>{x.name}</span>
          </button>
          {managing && (
            <>
              <button
                type="button"
                className="mk-icon"
                title={t("mail.templates.export")}
                disabled={!live}
                onClick={async () => {
                  const dest = await save({ defaultPath: `${x.name}.oft`, filters: [{ name: "Outlook template", extensions: ["oft"] }] });
                  if (dest) await templates.exportFile(x.id, dest).catch(fail);
                }}
              >
                <i className="ph ph-export" />
              </button>
              <button type="button" className="mk-icon" title={t("mail.templates.delete")} onClick={() => void templates.remove(x.id).then(reload).catch(fail)}>
                <i className="ph ph-trash" />
              </button>
            </>
          )}
        </div>
      ))}
      <div className="mk-menu-sep" />
      {naming === null ? (
        <button type="button" role="menuitem" className="mk-menu-item" onClick={() => setNaming("")}>
          <i className="ph ph-floppy-disk" />
          {t("mail.templates.saveAs")}
        </button>
      ) : (
        <form
          className="mk-tpl-name"
          onSubmit={(e) => {
            e.preventDefault();
            if (!naming.trim()) return;
            void templates
              .save({ id: "", name: naming.trim(), ...current() })
              .then(() => (setNaming(null), reload()))
              .catch(fail);
          }}
        >
          <input className="input" autoFocus placeholder={t("mail.templates.name")} value={naming} onChange={(e) => setNaming(e.target.value)} onKeyDown={(e) => e.key === "Escape" && setNaming(null)} />
          <button type="submit" className="btn btn-primary" disabled={!naming.trim()}>{t("common.save")}</button>
        </form>
      )}
      <button
        type="button"
        role="menuitem"
        className="mk-menu-item"
        disabled={!live}
        onClick={async () => {
          const p = await open({ multiple: false, filters: [{ name: t("mail.templates.oftFilter"), extensions: ["oft", "msg"] }] });
          if (typeof p === "string") await templates.importFile(p).then(reload).catch(fail);
        }}
      >
        <i className="ph ph-download-simple" />
        {t("mail.templates.import")}
      </button>
      <button type="button" role="menuitem" className="mk-menu-item" aria-pressed={managing} onClick={() => setManaging((v) => !v)}>
        <i className="ph ph-pencil-simple" />
        {managing ? t("mail.templates.doneManaging") : t("mail.templates.manage")}
      </button>
    </div>
  );
}
