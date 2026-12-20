import { useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { save } from "@tauri-apps/plugin-dialog";
import { live, mail, type MessageSummary } from "../mail/api";
import { request } from "../shell/intents";
import { onChanged, tasks, type Task, type TaskList } from "./api";
import "./people.css";

type ViewKey = "myday" | "important" | "planned" | "flagged" | "all" | "completed" | `list:${number}`;

const toDate = (ts: number | null) => (ts ? new Date(ts * 1000).toISOString().slice(0, 10) : "");
const fromDate = (s: string) => (s ? Date.UTC(Number(s.slice(0, 4)), Number(s.slice(5, 7)) - 1, Number(s.slice(8, 10))) / 1000 : null);
const toLocalDT = (ts: number | null) => {
  if (!ts) return "";
  const d = new Date(ts * 1000);
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}T${String(d.getHours()).padStart(2, "0")}:${String(d.getMinutes()).padStart(2, "0")}`;
};
const dueLabel = (ts: number) => new Date(ts * 1000).toLocaleDateString("en-GB", { weekday: "short", day: "numeric", month: "short", timeZone: "UTC" });
const overdue = (ts: number) => ts * 1000 < Date.UTC(new Date().getFullYear(), new Date().getMonth(), new Date().getDate());

/** Clear Tasks (design 5f). */
export function TasksApp() {
  const { t } = useTranslation();
  const [lists, setLists] = useState<TaskList[]>([]);
  const [view, setView] = useState<ViewKey>("myday");
  const [items, setItems] = useState<Task[]>([]);
  const [flagged, setFlagged] = useState<MessageSummary[]>([]);
  const [counts, setCounts] = useState<Record<string, number>>({});
  const [sel, setSel] = useState<number | null>(null);
  const [text, setText] = useState("");
  const [newList, setNewList] = useState<string | null>(null);
  const [step, setStep] = useState("");

  const load = useCallback(async () => {
    const [l, my, imp, plan, fl] = await Promise.all([tasks.lists(), tasks.items("myday"), tasks.items("important"), tasks.items("planned"), mail.flagged(0, 200)]);
    setLists(l);
    setFlagged(fl);
    setCounts({ myday: my.filter((x) => !x.completed).length, important: imp.length, planned: plan.length, flagged: fl.length });
    if (view !== "flagged") setItems(await tasks.items(view));
  }, [view]);
  useEffect(() => void load(), [load]);
  useEffect(() => onChanged("tasks", () => void load()), [load]);

  const current = items.find((x) => x.id === sel) ?? null;
  const update = async (tk: Task) => {
    setItems((xs) => xs.map((x) => (x.id === tk.id ? tk : x)));
    await tasks.save(tk);
    void load();
  };

  const smart: [ViewKey, string, string][] = [
    ["myday", "ph-sun", t("tasks.myday")],
    ["important", "ph-star", t("tasks.important")],
    ["planned", "ph-calendar-blank", t("tasks.planned")],
    ["flagged", "ph-flag", t("tasks.flagged")],
    ["completed", "ph-check-circle", t("tasks.completed")],
  ];
  const listName = view.startsWith("list:") ? lists.find((l) => `list:${l.id}` === view)?.name : smart.find(([k]) => k === view)?.[2];
  const currentList = view.startsWith("list:") ? lists.find((l) => `list:${l.id}` === view) : undefined;
  const syncedNote = (l: TaskList) =>
    [l.sharedWith, l.kind === "graph" ? t("tasks.onMicrosoft") : l.kind === "caldav" ? t("tasks.onServer") : "", l.readOnly ? t("tasks.readOnly") : ""].filter(Boolean).join(" · ");
  const listMeta = currentList ? syncedNote(currentList) : view === "myday" ? new Date().toLocaleDateString("en-GB", { weekday: "long", day: "numeric", month: "long" }) : "";
  const doneSteps = current ? current.steps.filter((s) => s.done).length : 0;

  return (
    <div className="pk-app">
      <div className="pk-groups tk-lists">
        {smart.map(([k, icon, name], i) => (
          <button key={k} type="button" className="mk-folder" aria-current={view === k ? "page" : undefined} style={{ marginTop: i === smart.length - 1 ? 8 : 0 }} onClick={() => (setView(k), setSel(null))}>
            <i className={`ph ${icon}`} />
            <span className="mk-folder-name">{name}</span>
            <span className="mk-folder-count">{counts[k] || ""}</span>
          </button>
        ))}
        <div className="tk-sep" />
        {lists.map((l) => (
          <button key={l.id} type="button" className="mk-folder" title={syncedNote(l) || undefined} aria-current={view === `list:${l.id}` ? "page" : undefined} onClick={() => (setView(`list:${l.id}`), setSel(null))}>
            <i className={`ph ${l.readOnly ? "ph-lock-simple" : l.kind === "local" ? "ph-list-checks" : "ph-cloud-check"}`} />
            <span className="mk-folder-name">{l.name}</span>
            <span className="mk-folder-count">{l.open || ""}</span>
          </button>
        ))}
        {newList !== null ? (
          <input
            className="input tk-newlist"
            autoFocus
            value={newList}
            placeholder={t("tasks.listName")}
            onChange={(e) => setNewList(e.target.value)}
            onKeyDown={async (e) => {
              if (e.key === "Enter" && newList.trim()) {
                const id = await tasks.addList(newList.trim());
                setNewList(null);
                setView(`list:${id}`);
                void load();
              }
              if (e.key === "Escape") setNewList(null);
            }}
            onBlur={() => setNewList(null)}
          />
        ) : (
          <button type="button" className="mk-link tk-addlist" onClick={() => setNewList("")}>
            <i className="ph ph-plus" /> {t("tasks.newList")}
          </button>
        )}
      </div>

      <div className="tk-main">
        <div className="tk-title">
          <span className="tk-name">{listName}</span>
          <span className="mk-muted">{listMeta}</span>
          <span className="tk-title-tools">
            <button
              type="button"
              className="mk-icon"
              title={t("tasks.export")}
              onClick={async () => {
                if (!live || view === "flagged") return;
                const p = await save({ defaultPath: `${listName ?? "tasks"}.ics`, filters: [{ name: "iCalendar (VTODO)", extensions: ["ics"] }] });
                if (p) await tasks.exportFile(view, p);
              }}
            >
              <i className="ph ph-export" />
            </button>
            {currentList && currentList.kind === "local" && lists.length > 1 && (
              <button
                type="button"
                className="mk-icon"
                title={t("tasks.deleteList")}
                onClick={async () => {
                  await tasks.deleteList(Number(view.slice(5)));
                  setView("myday");
                  void load();
                }}
              >
                <i className="ph ph-trash" />
              </button>
            )}
          </span>
        </div>
        {view !== "flagged" && view !== "completed" && (
          <label className="tk-add">
            <i className="ph ph-plus" />
            <input
              value={text}
              onChange={(e) => setText(e.target.value)}
              placeholder={t("tasks.addHint")}
              onKeyDown={async (e) => {
                if (e.key === "Enter" && text.trim()) {
                  await tasks.quickAdd(view === "planned" || view === "all" ? "all" : view, text.trim());
                  setText("");
                  void load();
                }
              }}
            />
          </label>
        )}
        <div className="tk-items">
          {view === "flagged"
            ? flagged.map((m) => (
                <div key={m.id} className="tk-item">
                  <span className="tk-circle" />
                  <div className="tk-item-main">
                    <div className="tk-item-title">{m.subject || t("mail.noSubject")}</div>
                    <div className="tk-item-meta">{m.from.name || m.from.email}</div>
                  </div>
                  <button type="button" className="tk-mail" onClick={() => request({ kind: "open-message", id: m.id })}>
                    <i className="ph ph-envelope-simple" />
                    {t("tasks.openEmail")}
                  </button>
                  <button type="button" className="mk-link" onClick={() => void tasks.fromMessage(m.id).then(() => (setView("myday"), load()))}>
                    {t("tasks.makeTask")}
                  </button>
                </div>
              ))
            : items.map((x) => (
                <div key={x.id} className="tk-item" aria-selected={x.id === sel} onClick={() => setSel(x.id)}>
                  <button
                    type="button"
                    className="tk-circle"
                    data-done={!!x.completed}
                    aria-label={x.completed ? t("tasks.markOpen") : t("tasks.markDone")}
                    onClick={(e) => {
                      e.stopPropagation();
                      void update({ ...x, completed: x.completed ? null : Math.floor(Date.now() / 1000) });
                    }}
                  >
                    <i className="ph-bold ph-check" />
                  </button>
                  <div className="tk-item-main">
                    <div className="tk-item-title" data-done={!!x.completed}>
                      {x.title}
                    </div>
                    <div className="tk-item-meta">
                      {x.due && <span data-overdue={!x.completed && overdue(x.due)}>{dueLabel(x.due)}</span>}
                      {x.steps.length > 0 && <span>{t("tasks.stepsOf", { done: x.steps.filter((s) => s.done).length, n: x.steps.length })}</span>}
                      {x.myDay && view !== "myday" && <span>{t("tasks.myday")}</span>}
                    </div>
                  </div>
                  {x.sourceFrom && (
                    <span className="tk-mail">
                      <i className="ph ph-envelope-simple" />
                      {x.sourceFrom}
                    </span>
                  )}
                  <button
                    type="button"
                    className="mk-icon"
                    data-on={x.important}
                    aria-label={t("tasks.important")}
                    onClick={(e) => {
                      e.stopPropagation();
                      void update({ ...x, important: !x.important });
                    }}
                  >
                    <i className={`ph${x.important ? "-fill" : ""} ph-star`} />
                  </button>
                </div>
              ))}
          {((view === "flagged" && flagged.length === 0) || (view !== "flagged" && items.length === 0)) && <div className="mk-empty">{t("tasks.empty")}</div>}
        </div>
      </div>

      {current && (
        <aside className="tk-detail">
          <input className="tk-detail-title" value={current.title} onChange={(e) => setItems((xs) => xs.map((x) => (x.id === current.id ? { ...x, title: e.target.value } : x)))} onBlur={() => void tasks.save(current)} aria-label={t("tasks.title")} />
          {current.steps.map((s, i) => (
            <label key={i} className="tk-step">
              <input type="checkbox" checked={s.done} onChange={() => void update({ ...current, steps: current.steps.map((x, j) => (j === i ? { ...x, done: !x.done } : x)) })} />
              <span data-done={s.done}>{s.title}</span>
              <button type="button" className="mk-icon" aria-label="remove" onClick={() => void update({ ...current, steps: current.steps.filter((_, j) => j !== i) })}>
                <i className="ph ph-x" />
              </button>
            </label>
          ))}
          <input
            className="input tk-step-add"
            placeholder={current.steps.length ? t("tasks.nextStep", { done: doneSteps, n: current.steps.length }) : t("tasks.addStep")}
            value={step}
            onChange={(e) => setStep(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter" && step.trim()) {
                void update({ ...current, steps: [...current.steps, { title: step.trim(), done: false }] });
                setStep("");
              }
            }}
          />
          <div className="tk-props">
            <label>
              <i className="ph ph-sun" />
              <input type="checkbox" checked={!!current.myDay} onChange={(e) => void update({ ...current, myDay: e.target.checked ? new Date().toISOString().slice(0, 10) : null })} />
              {t("tasks.addToMyDay")}
            </label>
            <label>
              <i className="ph ph-calendar-blank" />
              {t("tasks.due")}
              <input className="input" type="date" value={toDate(current.due)} onChange={(e) => void update({ ...current, due: fromDate(e.target.value) })} />
            </label>
            <label>
              <i className="ph ph-bell" />
              {t("tasks.remind")}
              <input className="input" type="datetime-local" value={toLocalDT(current.reminder)} onChange={(e) => void update({ ...current, reminder: e.target.value ? Math.floor(new Date(e.target.value).getTime() / 1000) : null })} />
            </label>
            <label>
              <i className="ph ph-list-checks" />
              <select className="input" value={current.listId} onChange={(e) => void update({ ...current, listId: Number(e.target.value) })} aria-label={t("tasks.list")}>
                {lists.map((l) => (
                  <option key={l.id} value={l.id}>
                    {l.name}
                  </option>
                ))}
              </select>
            </label>
          </div>
          {current.sourceMessage && (
            <button type="button" className="tk-source" onClick={() => request({ kind: "open-message", id: current.sourceMessage! })}>
              <div className="mk-muted">
                <i className="ph ph-envelope-simple" /> {t("tasks.fromEmail")}
              </div>
              <div>{current.sourceSubject}</div>
              <div className="mk-muted">{current.sourceFrom}</div>
            </button>
          )}
          <textarea className="input tk-notes" placeholder={t("tasks.notes")} value={current.notes} onChange={(e) => setItems((xs) => xs.map((x) => (x.id === current.id ? { ...x, notes: e.target.value } : x)))} onBlur={() => void tasks.save(current)} />
          <div className="tk-detail-foot">
            <span className="mk-muted">{t("tasks.vtodo")}</span>
            <button
              type="button"
              className="btn btn-ghost mk-danger"
              onClick={async () => {
                await tasks.remove(current.id);
                setSel(null);
                void load();
              }}
            >
              <i className="ph ph-trash" />
            </button>
          </div>
        </aside>
      )}
      {!live && <div className="mk-demo-badge">{t("mail.demo")}</div>}
    </div>
  );
}
