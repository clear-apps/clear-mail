import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { open, save as saveFile } from "@tauri-apps/plugin-dialog";
import { live, mail, onMailChanged, type Account, type Folder } from "../mail/api";
import { tools, type Condition, type Rule, type RuleStatus } from "./api";

const FIELDS = ["from", "to", "subject", "body", "header:List-Id", "size", "query"];
const OPS: Record<string, string[]> = {
  cc: ["contains", "is", "domain"],
  query: ["contains"],
  from: ["contains", "is", "domain", "starts"],
  to: ["contains", "is", "domain"],
  subject: ["contains", "is", "starts"],
  body: ["contains"],
  "header:List-Id": ["contains"],
  size: ["over", "under"],
};
const ACTIONS = ["move", "copy", "flag", "read", "forward", "junk", "delete"];
const blankRule = (): Rule => ({
  id: "",
  name: "",
  enabled: true,
  matchMode: "all",
  conditions: [{ field: "from", op: "contains", value: "" }],
  actions: [{ kind: "move", value: "" }],
  exceptions: [],
  stop: true,
  accounts: [],
});

function Toggle({ on, onChange, label }: { on: boolean; onChange: (v: boolean) => void; label: string }) {
  return <button type="button" className="tl-toggle" role="switch" aria-checked={on} aria-label={label} onClick={(e) => (e.stopPropagation(), onChange(!on))} />;
}

function CondRows({ title, rows, onChange, join }: { title: string; rows: Condition[]; onChange: (r: Condition[]) => void; join: string }) {
  const { t } = useTranslation();
  return (
    <div>
      <div className="rk-label tl-block-title">{title}</div>
      <div className="tl-rows">
        {rows.map((c, i) => (
          <div key={i} className="tl-row">
            <span className="tl-join">{i === 0 ? "" : join}</span>
            <select className="input tl-a" value={c.field} onChange={(e) => onChange(rows.map((x, j) => (j === i ? { ...x, field: e.target.value, op: OPS[e.target.value][0] } : x)))} aria-label={t("rules.field")}>
              {(FIELDS.includes(c.field) ? FIELDS : [...FIELDS, c.field]).map((f) => (
                <option key={f} value={f}>
                  {t(`rules.fields.${f.replace(":", "_")}`)}
                </option>
              ))}
            </select>
            <select className="input tl-b" value={c.op} onChange={(e) => onChange(rows.map((x, j) => (j === i ? { ...x, op: e.target.value } : x)))} aria-label={t("rules.op")}>
              {(OPS[c.field] ?? OPS.subject).map((o) => (
                <option key={o} value={o}>
                  {t(`rules.ops.${o}`)}
                </option>
              ))}
            </select>
            <input
              className="input tl-c"
              value={c.value}
              placeholder={c.field === "size" ? "KB" : c.op === "domain" ? "eon.ro, orange.ro" : t("rules.valueHint")}
              onChange={(e) => onChange(rows.map((x, j) => (j === i ? { ...x, value: e.target.value } : x)))}
              aria-label={t("rules.value")}
            />
            <button type="button" className="mk-icon" aria-label="remove" onClick={() => onChange(rows.filter((_, j) => j !== i))}>
              <i className="ph ph-x" />
            </button>
          </div>
        ))}
        <button type="button" className="mk-link tl-add" onClick={() => onChange([...rows, { field: "subject", op: "contains", value: "" }])}>
          + {t("rules.add")}
        </button>
      </div>
    </div>
  );
}

/** Rules & filters (design 5d). */
export function RulesSettings() {
  const { t } = useTranslation();
  const [rules, setRules] = useState<Rule[]>([]);
  const [sel, setSel] = useState<Rule | null>(null);
  const [status, setStatus] = useState<RuleStatus[]>([]);
  const [preview, setPreview] = useState("");
  const [matches, setMatches] = useState<number | null>(null);
  const [accounts, setAccounts] = useState<Account[]>([]);
  const [folders, setFolders] = useState<Folder[]>([]);
  const [drag, setDrag] = useState<number | null>(null);
  const [msg, setMsg] = useState<string | null>(null);

  const load = async () => {
    const [r, s, a, f] = await Promise.all([tools.rules(), tools.ruleStatus(), mail.accounts(), mail.folders()]);
    setRules(r);
    setStatus(s);
    setAccounts(a);
    setFolders(f);
    setSel((cur) => (cur ? r.find((x) => x.id === cur.id) ?? cur : r[0] ?? blankRule()));
  };
  useEffect(() => void load(), []);
  // Filters changed in a webmail arrive with the periodic sync.
  useEffect(() => onMailChanged((k) => k === "rules" && void load()), []); // eslint-disable-line react-hooks/exhaustive-deps
  const [syncing, setSyncing] = useState(false);
  const isRaw = (r: Rule) => r.actions.some((a) => a.kind === "sieve" || a.kind === "gmail");
  const [gmailMsg, setGmailMsg] = useState<string | null>(null);
  const gmailAccount = () => accounts.find((a) => a.imap.host.endsWith("gmail.com")) ?? accounts[0];
  const importGmail = async () => {
    const acc = gmailAccount();
    const p = await open({ multiple: false, filters: [{ name: "Gmail filters", extensions: ["xml"] }] });
    if (!acc || !p || Array.isArray(p)) return;
    try {
      const n = await tools.importGmailFilters(p, acc.id);
      setGmailMsg(t("rules.gmailImported", { n, email: acc.email }));
      await load();
    } catch (e) {
      setGmailMsg(String(e));
    }
  };
  const exportGmail = async () => {
    const acc = gmailAccount();
    const p = await saveFile({ defaultPath: "mailFilters.xml", filters: [{ name: "Gmail filters", extensions: ["xml"] }] });
    if (!p) return;
    try {
      const [n, skipped] = await tools.exportGmailFilters(acc?.id ?? null, p);
      setGmailMsg(t("rules.gmailExported", { n, skipped }));
    } catch (e) {
      setGmailMsg(String(e));
    }
  };

  useEffect(() => {
    if (!sel || !accounts[0]) return;
    let stale = false;
    const timer = window.setTimeout(async () => {
      const m = await tools.countMatches(sel);
      if (!stale) setMatches(m);
      // Preview the script with this rule as it is now (saved rules + the edited one).
      if (!stale) setPreview(await tools.sievePreview(accounts[0].id));
    }, 300);
    return () => {
      stale = true;
      window.clearTimeout(timer);
    };
  }, [sel, accounts]);

  const save = async (r: Rule) => {
    const st = await tools.saveRule(r);
    setStatus(st);
    setMsg(st.every((x) => x.mode === "server") ? t("rules.savedServer") : t("rules.savedDesktop"));
    await load();
  };

  const summary = (r: Rule) =>
    isRaw(r) ? t("rules.serverRule") : [
      r.conditions.map((c) => `${t(`rules.fields.${c.field.replace(":", "_")}`)} ${t(`rules.ops.${c.op}`)} ${c.value}`).join(r.matchMode === "any" ? " or " : " and "),
      "→",
      r.actions.map((a) => `${t(`rules.actions.${a.kind}`)} ${a.value}`.trim()).join(", "),
    ].join(" ");
  const serverAll = status.length > 0 && status.every((s) => s.mode === "server");
  const folderNames = [...new Set(folders.filter((f) => f.role !== "inbox").map((f) => f.path))];

  return (
    <div className="tl-rules">
      <div className="tl-list">
        <div className="tl-list-head">
          <span className="rk-settings-h">{t("rules.title")}</span>
          <span className="mk-muted">{t("rules.topToBottom")}</span>
          <button
            type="button"
            className="btn btn-secondary"
            disabled={syncing}
            title={t("rules.syncTip")}
            onClick={async () => {
              setSyncing(true);
              try {
                setStatus(await tools.syncRules());
                await load();
              } finally {
                setSyncing(false);
              }
            }}
          >
            <i className={`ph ph-arrows-clockwise${syncing ? " tl-spin" : ""}`} />
            {t("rules.sync")}
          </button>
          <button type="button" className="btn btn-primary" onClick={() => setSel(blankRule())}>
            <i className="ph ph-plus" />
            {t("rules.new")}
          </button>
        </div>
        {rules.map((r, i) => (
          <div
            key={r.id}
            className="tl-card"
            aria-current={sel?.id === r.id}
            draggable
            onDragStart={() => setDrag(i)}
            onDragOver={(e) => e.preventDefault()}
            onDrop={async () => {
              if (drag == null || drag === i) return;
              const next = [...rules];
              const [m] = next.splice(drag, 1);
              next.splice(i, 0, m);
              setRules(next);
              setDrag(null);
              setStatus(await tools.reorderRules(next.map((x) => x.id)));
            }}
            onClick={() => setSel(r)}
          >
            <i className="ph ph-dots-six-vertical tl-grip" />
            <div className="tl-card-main">
              <div className="tl-card-name">{r.name || t("rules.untitled")}</div>
              <div className="tl-card-sum">{summary(r)}</div>
              <div className="tl-card-where">
                <i className={`ph ${serverAll ? "ph-cloud-check" : "ph-desktop"}`} />
                {serverAll ? t("rules.onServer") : t("rules.inApp")}
              </div>
            </div>
            {!isRaw(r) && <Toggle on={r.enabled} label={t("rules.enabled")} onChange={(v) => void save({ ...r, enabled: v })} />}
          </div>
        ))}
        {rules.length === 0 && <div className="mk-empty">{t("rules.none")}</div>}
        <div className="tl-gmail">
          <span className="mk-muted">{t("rules.gmailFile")}</span>
          <button type="button" className="btn btn-ghost" disabled={!live} onClick={() => void importGmail()}>
            <i className="ph ph-download-simple" /> {t("rules.gmailImport")}
          </button>
          <button type="button" className="btn btn-ghost" disabled={!live} onClick={() => void exportGmail()}>
            <i className="ph ph-upload-simple" /> {t("rules.gmailExport")}
          </button>
        </div>
        {gmailMsg && <div className="mk-help">{gmailMsg}</div>}
      </div>

      {sel && isRaw(sel) && (
        <div className="tl-editor">
          <div className="rk-settings-h">{sel.name}</div>
          <div className="mk-help">{t("rules.serverRuleHelp")}</div>
          <div className="tl-sieve">
            <pre>{(() => {
              const a = sel.actions.find((x) => x.kind === "sieve" || x.kind === "gmail");
              if (a?.kind !== "gmail") return a?.value;
              try {
                return JSON.stringify(JSON.parse(a.value), null, 2);
              } catch {
                return a.value;
              }
            })()}</pre>
          </div>
          <div className="tl-actions">
            <button
              type="button"
              className="btn btn-ghost mk-danger"
              onClick={async () => {
                setStatus(await tools.deleteRule(sel.id));
                setSel(null);
                void load();
              }}
            >
              {t("rules.delete")}
            </button>
          </div>
        </div>
      )}
      {sel && !isRaw(sel) && (
        <div className="tl-editor">
          <div className="field">
            <label htmlFor="rl-name">{t("rules.name")}</label>
            <input id="rl-name" className="input tl-name" value={sel.name} placeholder={t("rules.namePh")} onChange={(e) => setSel({ ...sel, name: e.target.value })} />
          </div>
          <div className="seg tl-mode">
            {(["all", "any"] as const).map((m) => (
              <label key={m} className="seg-opt">
                <input type="radio" name="rl-mode" checked={sel.matchMode === m} onChange={() => setSel({ ...sel, matchMode: m })} />
                {t(`rules.mode.${m}`)}
              </label>
            ))}
          </div>
          <CondRows title={t("rules.if")} rows={sel.conditions} join={sel.matchMode === "any" ? t("rules.or") : t("rules.and")} onChange={(conditions) => setSel({ ...sel, conditions })} />
          <div>
            <div className="rk-label tl-block-title">{t("rules.doThis")}</div>
            <div className="tl-rows">
              {sel.actions.map((a, i) => (
                <div key={i} className="tl-row">
                  <span className="tl-join">{i === 0 ? "" : t("rules.and")}</span>
                  <select className="input tl-a" value={a.kind} onChange={(e) => setSel({ ...sel, actions: sel.actions.map((x, j) => (j === i ? { kind: e.target.value, value: "" } : x)) })} aria-label={t("rules.action")}>
                    {ACTIONS.map((k) => (
                      <option key={k} value={k}>
                        {t(`rules.actions.${k}`)}
                      </option>
                    ))}
                  </select>
                  {(a.kind === "move" || a.kind === "copy") && (
                    <>
                      <input className="input tl-c" list="rl-folders" value={a.value} placeholder={t("rules.folderPh")} onChange={(e) => setSel({ ...sel, actions: sel.actions.map((x, j) => (j === i ? { ...x, value: e.target.value } : x)) })} aria-label={t("rules.folder")} />
                      <datalist id="rl-folders">
                        {folderNames.map((f) => (
                          <option key={f} value={f} />
                        ))}
                      </datalist>
                    </>
                  )}
                  {a.kind === "forward" && (
                    <input className="input tl-c" type="email" value={a.value} placeholder="contabilitate@example.com" onChange={(e) => setSel({ ...sel, actions: sel.actions.map((x, j) => (j === i ? { ...x, value: e.target.value } : x)) })} aria-label={t("rules.forwardTo")} />
                  )}
                  <button type="button" className="mk-icon" aria-label="remove" onClick={() => setSel({ ...sel, actions: sel.actions.filter((_, j) => j !== i) })}>
                    <i className="ph ph-x" />
                  </button>
                </div>
              ))}
              <button type="button" className="mk-link tl-add" onClick={() => setSel({ ...sel, actions: [...sel.actions, { kind: "flag", value: "" }] })}>
                + {t("rules.add")}
              </button>
            </div>
          </div>
          <CondRows title={t("rules.exceptIf")} rows={sel.exceptions} join={t("rules.or")} onChange={(exceptions) => setSel({ ...sel, exceptions })} />
          <div className="tl-checks">
            <label className="ck-check">
              <input type="checkbox" checked={sel.stop} onChange={(e) => setSel({ ...sel, stop: e.target.checked })} />
              {t("rules.stop")}
            </label>
            <label className="ck-check">
              <input type="checkbox" checked={sel.accounts.length === 0} onChange={(e) => setSel({ ...sel, accounts: e.target.checked ? [] : accounts.slice(0, 1).map((a) => a.id) })} />
              {t("rules.allAccounts", { count: accounts.length, n: accounts.length })}
            </label>
            {sel.accounts.length > 0 &&
              accounts.map((a) => (
                <label key={a.id} className="ck-check">
                  <input type="checkbox" checked={sel.accounts.includes(a.id)} onChange={(e) => setSel({ ...sel, accounts: e.target.checked ? [...sel.accounts, a.id] : sel.accounts.filter((x) => x !== a.id) })} />
                  {a.email}
                </label>
              ))}
          </div>
          <div className="tl-sieve">
            <div className="tl-sieve-note">
              <i className={`ph ${serverAll ? "ph-cloud-check" : "ph-desktop"}`} />
              {status.length === 0
                ? t("rules.notPublished")
                : status.map((s) => (s.mode === "server" ? t("rules.statusServer", { email: s.email, detail: s.detail }) : t("rules.statusDesktop", { email: s.email }))).join(" · ")}
            </div>
            <pre>{preview}</pre>
          </div>
          {msg && <div className="mk-help">{msg}</div>}
          <div className="tl-actions">
            {sel.id && (
              <button
                type="button"
                className="btn btn-secondary"
                onClick={async () => {
                  const n = await tools.runRule(sel.id);
                  setMsg(t("rules.ran", { n }));
                }}
              >
                {t("rules.runExisting", { n: matches ?? "…" })}
              </button>
            )}
            <button
              type="button"
              className="btn btn-primary"
              disabled={!sel.conditions.length || !sel.actions.length}
              onClick={() => void save({ ...sel, name: sel.name.trim() || t("rules.untitled") })}
            >
              {t("rules.save")}
            </button>
            {sel.id && (
              <button
                type="button"
                className="btn btn-ghost mk-danger"
                onClick={async () => {
                  setStatus(await tools.deleteRule(sel.id));
                  setSel(null);
                  void load();
                }}
              >
                {t("rules.delete")}
              </button>
            )}
          </div>
        </div>
      )}
    </div>
  );
}
