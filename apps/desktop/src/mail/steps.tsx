// Quick steps, Sweep, Ignore conversation and Search folders (REQUIREMENTS M3).
import { invoke } from "@tauri-apps/api/core";
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { live, type Folder, type MessageSummary } from "./api";

export interface StepAction { kind: string; value: string }
export interface QuickStep { id: string; name: string; icon: string; actions: StepAction[] }
export interface SearchFolder { id: string; name: string; query: string }
export type SweepMode = "all" | "all-and-future" | "keep-latest" | "older-than";
export interface SweepRequest { messageId: number; mode: SweepMode; days: number; action: "delete" | "archive" | "move"; folderId: number | null }

const DEMO_STEPS: QuickStep[] = [
  { id: "done", name: "Done", icon: "check-circle", actions: [{ kind: "read", value: "" }, { kind: "archive", value: "" }] },
  { id: "follow-up", name: "Follow up", icon: "flag", actions: [{ kind: "flag", value: "" }, { kind: "read", value: "" }] },
];
let demoFolders: SearchFolder[] = [
  { id: "unread", name: "Unread mail", query: "is:unread" },
  { id: "attachments", name: "With attachments", query: "has:attachment" },
];

function call<T>(cmd: string, args: Record<string, unknown>, demo: () => T): Promise<T> {
  return live ? invoke<T>(cmd, args) : Promise.resolve(demo());
}

export const steps = {
  list: () => call<QuickStep[]>("qs_list", {}, () => DEMO_STEPS),
  save: (list: QuickStep[]) => call<void>("qs_save", { steps: list }, () => undefined),
  run: (id: string, ids: number[]) => call<void>("qs_run", { id, ids }, () => undefined),
  searchFolders: () => call<SearchFolder[]>("sf_list", {}, () => demoFolders),
  saveSearchFolders: (list: SearchFolder[]) => call<void>("sf_save", { list }, () => void (demoFolders = list)),
  searchFolderMessages: (id: string) => call<MessageSummary[]>("sf_messages", { id }, () => []),
  ignore: (id: number) => call<number>("conv_ignore", { id }, () => 1),
  unignore: (id: number) => call<void>("conv_unignore", { id }, () => undefined),
  sweepPreview: (req: SweepRequest) => call<number>("sweep_preview", { req }, () => 3),
  sweep: (req: SweepRequest) => call<number>("sweep_run", { req }, () => 3),
};

/** Action kinds a quick step can contain, in the order the editor offers them. */
export const STEP_KINDS = ["read", "unread", "flag", "unflag", "pin", "category", "task", "forward", "move", "archive", "delete", "junk"] as const;
const NEEDS_VALUE = new Set(["category", "forward", "move"]);

/** Ribbon menu: run a quick step on the selection, or open the editor. */
export function QuickStepsMenu({ list, disabled, onRun, onManage }: { list: QuickStep[]; disabled: boolean; onRun: (s: QuickStep) => void; onManage: () => void }) {
  const { t } = useTranslation();
  return (
    <div className="mk-menu mk-rb-menu" role="menu">
      {list.map((s) => (
        <button key={s.id} type="button" role="menuitem" disabled={disabled} onClick={() => onRun(s)}>
          <i className={`ph ph-${s.icon || "lightning"}`} />
          {s.name}
        </button>
      ))}
      <div className="mk-menu-sep" />
      <button type="button" role="menuitem" onClick={onManage}>
        <i className="ph ph-gear-six" />
        {t("mail.steps.manage")}
      </button>
    </div>
  );
}

export function QuickStepsDialog({ onClose }: { onClose: (changed: boolean) => void }) {
  const { t } = useTranslation();
  const [list, setList] = useState<QuickStep[] | null>(null);
  const [error, setError] = useState("");
  useEffect(() => void steps.list().then(setList), []);
  if (!list) return null;
  const upd = (i: number, s: Partial<QuickStep>) => setList(list.map((x, j) => (j === i ? { ...x, ...s } : x)));
  const updAct = (i: number, k: number, a: Partial<StepAction>) => upd(i, { actions: list[i].actions.map((x, j) => (j === k ? { ...x, ...a } : x)) });
  return (
    <div className="dialog-backdrop mk-setup-backdrop" onClick={() => onClose(false)}>
      <div className="dialog mk-steps" onClick={(e) => e.stopPropagation()} role="dialog" aria-label={t("mail.steps.title")}>
        <div className="dialog-title">{t("mail.steps.title")}</div>
        <div className="mk-help">{t("mail.steps.help")}</div>
        <div className="mk-steps-list">
          {list.map((s, i) => (
            <div key={s.id} className="mk-step">
              <div className="mk-step-head">
                <input className="input" value={s.name} placeholder={t("mail.steps.name")} onChange={(e) => upd(i, { name: e.target.value })} />
                <button type="button" className="mk-icon" title={t("mail.steps.remove")} onClick={() => setList(list.filter((_, j) => j !== i))}>
                  <i className="ph ph-trash" />
                </button>
              </div>
              {s.actions.map((a, k) => (
                <div key={k} className="mk-step-act">
                  <select className="input" value={a.kind} onChange={(e) => updAct(i, k, { kind: e.target.value, value: "" })}>
                    {STEP_KINDS.map((x) => (
                      <option key={x} value={x}>{t(`mail.steps.kinds.${x}`)}</option>
                    ))}
                  </select>
                  {NEEDS_VALUE.has(a.kind) && (
                    <input className="input" value={a.value} placeholder={t(`mail.steps.valueHint.${a.kind}`)} onChange={(e) => updAct(i, k, { value: e.target.value })} />
                  )}
                  <button type="button" className="mk-icon" title={t("mail.steps.remove")} onClick={() => upd(i, { actions: s.actions.filter((_, j) => j !== k) })}>
                    <i className="ph ph-x" />
                  </button>
                </div>
              ))}
              <button type="button" className="btn btn-ghost" onClick={() => upd(i, { actions: [...s.actions, { kind: "read", value: "" }] })}>
                <i className="ph ph-plus" /> {t("mail.steps.addAction")}
              </button>
            </div>
          ))}
        </div>
        <button type="button" className="btn btn-ghost" onClick={() => setList([...list, { id: crypto.randomUUID(), name: "", icon: "lightning", actions: [{ kind: "read", value: "" }] }])}>
          <i className="ph ph-plus" /> {t("mail.steps.new")}
        </button>
        {error && <div className="mk-error">{error}</div>}
        <div className="dialog-actions">
          <button type="button" className="btn btn-ghost" onClick={() => onClose(false)}>{t("common.cancel")}</button>
          <button
            type="button"
            className="btn btn-primary"
            onClick={() =>
              void steps
                .save(list)
                .then(() => onClose(true))
                .catch((e) => setError(String(e)))
            }
          >
            {t("common.save")}
          </button>
        </div>
      </div>
    </div>
  );
}

/** Sweep (Outlook "Sweep"): clean up everything from one sender in this folder. */
export function SweepDialog({ message, folders, onClose, onDone }: { message: MessageSummary; folders: Folder[]; onClose: () => void; onDone: (n: number) => void }) {
  const { t } = useTranslation();
  const [mode, setMode] = useState<SweepMode>("all");
  const [days, setDays] = useState(10);
  const [action, setAction] = useState<"delete" | "archive" | "move">("delete");
  const [folderId, setFolderId] = useState<number | null>(null);
  const [count, setCount] = useState<number | null>(null);
  const [error, setError] = useState("");
  const req: SweepRequest = { messageId: message.id, mode, days, action, folderId };
  const targets = folders.filter((f) => f.accountId === message.accountId && f.role !== "all" && f.role !== "flagged" && f.id !== message.folderId);
  useEffect(() => {
    void steps.sweepPreview({ messageId: message.id, mode, days, action, folderId }).then(setCount).catch(() => setCount(null));
  }, [message.id, mode, days, action, folderId]);
  const modes: SweepMode[] = ["all", "all-and-future", "keep-latest", "older-than"];
  return (
    <div className="dialog-backdrop mk-setup-backdrop" onClick={onClose}>
      <div className="dialog mk-sweep" onClick={(e) => e.stopPropagation()} role="dialog" aria-label={t("mail.sweep.title")}>
        <div className="dialog-title">{t("mail.sweep.title")}</div>
        <div className="mk-help">{t("mail.sweep.from", { sender: message.from.name ? `${message.from.name} <${message.from.email}>` : message.from.email })}</div>
        <div className="mk-sweep-modes" role="radiogroup">
          {modes.map((m) => (
            <label key={m} className="mk-radio">
              <input type="radio" name="sweep-mode" checked={mode === m} onChange={() => setMode(m)} />
              <span>
                {m === "older-than" ? (
                  <>
                    {t("mail.sweep.modes.olderThanA")}{" "}
                    <input className="input mk-sweep-days" type="number" min={1} value={days} onChange={(e) => setDays(Math.max(1, Number(e.target.value) || 1))} />{" "}
                    {t("mail.sweep.modes.olderThanB")}
                  </>
                ) : (
                  t(`mail.sweep.modes.${m}`)
                )}
              </span>
            </label>
          ))}
        </div>
        <div className="mk-sweep-action">
          <span>{t("mail.sweep.then")}</span>
          <select className="input" value={action} onChange={(e) => setAction(e.target.value as typeof action)}>
            <option value="delete">{t("mail.sweep.actions.delete")}</option>
            <option value="archive">{t("mail.sweep.actions.archive")}</option>
            {(mode === "all" || mode === "all-and-future") && <option value="move">{t("mail.sweep.actions.move")}</option>}
          </select>
          {action === "move" && (
            <select className="input" value={folderId ?? ""} onChange={(e) => setFolderId(e.target.value ? Number(e.target.value) : null)}>
              <option value="">{t("mail.sweep.pickFolder")}</option>
              {targets.map((f) => (
                <option key={f.id} value={f.id}>{f.role ? t(`mail.folders.${f.role}`, { defaultValue: f.name }) : f.path}</option>
              ))}
            </select>
          )}
        </div>
        <div className="mk-help">
          {count === null ? "" : t("mail.sweep.count", { count })}
          {mode === "all-and-future" && ` ${t("mail.sweep.ruleNote")}`}
          {(mode === "keep-latest" || mode === "older-than") && ` ${t("mail.sweep.standingNote")}`}
        </div>
        {error && <div className="mk-error">{error}</div>}
        <div className="dialog-actions">
          <button type="button" className="btn btn-ghost" onClick={onClose}>{t("common.cancel")}</button>
          <button
            type="button"
            className="btn btn-primary"
            disabled={action === "move" && folderId === null}
            onClick={() =>
              void steps
                .sweep(req)
                .then(onDone)
                .catch((e) => setError(String(e)))
            }
          >
            {t("mail.sweep.run")}
          </button>
        </div>
      </div>
    </div>
  );
}

/** Small inline form in the folder pane to add a search folder. */
export function NewSearchFolder({ initialQuery, onSave, onCancel }: { initialQuery: string; onSave: (f: SearchFolder) => void; onCancel: () => void }) {
  const { t } = useTranslation();
  const [name, setName] = useState("");
  const [query, setQuery] = useState(initialQuery);
  const ok = name.trim() && query.trim();
  return (
    <form
      className="mk-sf-form"
      onSubmit={(e) => {
        e.preventDefault();
        if (ok) onSave({ id: crypto.randomUUID(), name: name.trim(), query: query.trim() });
      }}
      onKeyDown={(e) => e.key === "Escape" && onCancel()}
    >
      <input className="input" autoFocus placeholder={t("mail.searchFolders.name")} value={name} onChange={(e) => setName(e.target.value)} />
      <input className="input" placeholder={t("mail.searchFolders.query")} value={query} onChange={(e) => setQuery(e.target.value)} />
      <div className="mk-sf-actions">
        <button type="button" className="btn btn-ghost" onClick={onCancel}>{t("common.cancel")}</button>
        <button type="submit" className="btn btn-primary" disabled={!ok}>{t("common.save")}</button>
      </div>
    </form>
  );
}
