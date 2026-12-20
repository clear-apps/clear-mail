import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { mail, onMailChanged, type Account, type AccountConfig, type Check, type Security } from "./api";
import { AccountSetup } from "./AccountSetup";

const MONO: Record<string, string> = { gmail: "G", microsoft: "MS", icloud: "iC", yahoo: "Y!", fastmail: "F", zoho: "Z", gmx: "GMX", aol: "AOL", proton: "P" };
const STATUS_COLOR: Record<string, string> = {
  synced: "var(--color-accent)",
  syncing: "var(--color-neutral-400)",
  error: "oklch(0.72 0.15 25)",
  "needs-password": "oklch(0.75 0.13 60)",
};

/** "IMAP / SMTP", "POP3 / SMTP" or "CalDAV / CardDAV" for an account. */
export function protocolLabel(a: { protocol?: string }) {
  return a.protocol === "pop3" ? "POP3 / SMTP" : a.protocol === "dav" ? "CalDAV / CardDAV" : "IMAP / SMTP";
}

function useAccounts() {
  const [accounts, setAccounts] = useState<Account[]>([]);
  useEffect(() => {
    const load = () => void mail.allAccounts().then(setAccounts);
    load();
    return onMailChanged((k) => k === "accounts" && load());
  }, []);
  return accounts.filter((a) => a.protocol !== "local");
}

/** Settings → Accounts (Mail 3b): connected accounts + server settings + connection test. */
export function AccountsSettings() {
  const { t } = useTranslation();
  const accounts = useAccounts();
  const [sel, setSel] = useState<string | null>(null);
  const [cfg, setCfg] = useState<AccountConfig | null>(null);
  const [password, setPassword] = useState("");
  const [checks, setChecks] = useState<Check[] | null>(null);
  const [busy, setBusy] = useState("");
  const [msg, setMsg] = useState<string | null>(null);
  const [confirmRemove, setConfirmRemove] = useState(false);
  const [adding, setAdding] = useState(false);
  const acc = accounts.find((a) => a.id === sel) ?? accounts[0];

  useEffect(() => {
    if (!acc) return;
    setCfg({ email: acc.email, displayName: acc.displayName, provider: acc.provider, username: acc.username, imap: acc.imap, smtp: acc.smtp, davUrl: acc.davUrl, protocol: acc.protocol });
    setPassword("");
    setChecks(null);
    setMsg(null);
    setConfirmRemove(false);
  }, [acc?.id]); // eslint-disable-line react-hooks/exhaustive-deps

  const server = (which: "imap" | "smtp", field: "host" | "port" | "security", v: string) =>
    cfg && setCfg({ ...cfg, [which]: { ...cfg[which], [field]: field === "port" ? Number(v) || 0 : v } });

  const test = async () => {
    if (!cfg) return;
    if (!password) return setMsg(t("settings.accounts.passwordForTest"));
    setBusy("test");
    try {
      setChecks(await mail.test(cfg, password));
    } finally {
      setBusy("");
    }
  };

  const save = async () => {
    if (!cfg || !acc) return;
    setBusy("save");
    try {
      await mail.updateAccount(acc.id, cfg, password || undefined);
      setMsg(t("settings.accounts.saved"));
      setPassword("");
    } catch (e) {
      setMsg(String(e));
    } finally {
      setBusy("");
    }
  };

  return (
    <div className="mk-acc-settings">
      <div className="mk-acc-list">
        <div className="mk-acc-head">
          <h2 className="rk-settings-h">{t("settings.sections.accounts")}</h2>
          <button type="button" className="btn btn-primary" onClick={() => setAdding(true)}>
            <i className="ph ph-plus" />
            {t("mail.addAccount")}
          </button>
        </div>
        {accounts.map((a) => (
          <button key={a.id} type="button" className="mk-acc-card" aria-current={a.id === acc?.id} onClick={() => setSel(a.id)}>
            <span className="mk-mono">{MONO[a.provider] ?? a.email.slice(0, 2).toUpperCase()}</span>
            <span className="mk-acc-main">
              <span className="mk-acc-top">
                <span className="mk-acc-addr">{a.email}</span>
                <span className="mk-acc-status" style={{ color: STATUS_COLOR[a.status] }}>
                  <span style={{ background: STATUS_COLOR[a.status] }} />
                  {t(`settings.accounts.status.${a.status}`)}
                </span>
              </span>
              <span className="mk-acc-type">
                {protocolLabel(a)} · {a.protocol === "dav" ? a.davUrl.replace(/^https?:\/\//, "") : a.imap.host}
              </span>
              <span className="mk-acc-tags">
                {a.protocol !== "dav" && <span className="tag tag-neutral">{t("apps.mail")}</span>}
                {a.davUrl && <span className="tag tag-neutral">{t("apps.calendar")}</span>}
                {a.protocol === "dav" && <span className="tag tag-neutral">{t("apps.contacts")}</span>}
              </span>
            </span>
          </button>
        ))}
        {accounts.length === 0 && <div className="mk-empty">{t("settings.accounts.none")}</div>}
      </div>

      {acc && cfg && (
        <div className="mk-acc-detail">
          <div>
            <div className="mk-acc-title">{acc.email} · {protocolLabel(acc)}</div>
            <div className="mk-help">{acc.statusDetail ?? t("settings.accounts.manual")}</div>
          </div>
          <div className="mk-setup-grid2">
            <div className="field">
              <label htmlFor="as-name">{t("mail.setup.name")}</label>
              <input id="as-name" className="input" value={cfg.displayName} onChange={(e) => setCfg({ ...cfg, displayName: e.target.value })} />
            </div>
            <div className="field">
              <label htmlFor="as-user">{t("mail.setup.username")}</label>
              <input id="as-user" className="input" value={cfg.username} onChange={(e) => setCfg({ ...cfg, username: e.target.value })} />
            </div>
          </div>
          {acc.protocol !== "dav" && <div className="mk-server-grid">
            <div className="field">
              <label htmlFor="as-imap">{t("mail.setup.imapServer")}</label>
              <input id="as-imap" className="input" value={cfg.imap.host} onChange={(e) => server("imap", "host", e.target.value)} />
            </div>
            <div className="field">
              <label>{t("mail.setup.port")}</label>
              <input aria-label="IMAP port" className="input" value={cfg.imap.port} onChange={(e) => server("imap", "port", e.target.value)} />
            </div>
            <Seg value={cfg.imap.security} onChange={(v) => server("imap", "security", v)} name="as-imap-sec" />
            <div className="field">
              <label htmlFor="as-smtp">{t("mail.setup.smtpServer")}</label>
              <input id="as-smtp" className="input" value={cfg.smtp.host} onChange={(e) => server("smtp", "host", e.target.value)} />
            </div>
            <div className="field">
              <label>{t("mail.setup.port")}</label>
              <input aria-label="SMTP port" className="input" value={cfg.smtp.port} onChange={(e) => server("smtp", "port", e.target.value)} />
            </div>
            <Seg value={cfg.smtp.security} onChange={(v) => server("smtp", "security", v)} name="as-smtp-sec" />
          </div>}
          <div className="field">
            <label htmlFor="as-dav">{t("settings.accounts.dav")}</label>
            <input id="as-dav" className="input" placeholder="https://dav.example.com/" value={cfg.davUrl} onChange={(e) => setCfg({ ...cfg, davUrl: e.target.value })} />
            <div className="mk-help">{t("settings.accounts.davHelp")}</div>
          </div>
          <div className="field">
            <label htmlFor="as-pass">{t("settings.accounts.newPassword")}</label>
            <input id="as-pass" className="input" type="password" autoComplete="off" value={password} onChange={(e) => setPassword(e.target.value)} />
          </div>
          <div className="mk-checks">
            <div className="mk-checks-title">{t("mail.setup.connectionTest")}</div>
            {!checks && <div className="mk-check mk-muted">{busy === "test" ? t("mail.setup.testing") : t("settings.accounts.testHint")}</div>}
            {checks?.map((c) => (
              <div key={c.label} className="mk-check" data-ok={c.ok}>
                <i className={`ph ${c.ok ? "ph-check-circle" : "ph-x-circle"}`} />
                <span className="mk-check-label">
                  {t(`mail.setup.checks.${c.label}`, { detail: c.detail })}
                  {!c.ok && <span className="mk-check-err">{c.detail}</span>}
                </span>
                <span className="mk-muted">{c.ok ? `${c.ms} ms` : ""}</span>
              </div>
            ))}
          </div>
          {msg && <div className="mk-help">{msg}</div>}
          <div className="mk-acc-actions">
            <button type="button" className="btn btn-secondary" disabled={!!busy} onClick={() => void test()}>
              {checks ? t("mail.setup.testAgain") : t("mail.setup.test")}
            </button>
            <button type="button" className="btn btn-primary" disabled={!!busy} onClick={() => void save()}>
              {t("settings.accounts.save")}
            </button>
            <button type="button" className="btn btn-secondary" onClick={() => void mail.sync(acc.id)}>
              <i className="ph ph-arrows-clockwise" />
              {t("settings.accounts.syncNow")}
            </button>
            <span className="mk-acc-spacer" />
            {confirmRemove ? (
              <>
                <span className="mk-help">{t("settings.accounts.removeConfirm")}</span>
                <button type="button" className="btn btn-secondary" onClick={() => setConfirmRemove(false)}>
                  {t("common.cancel")}
                </button>
                <button type="button" className="btn btn-primary mk-danger" onClick={() => void mail.removeAccount(acc.id).then(() => setSel(null))}>
                  {t("settings.accounts.remove")}
                </button>
              </>
            ) : (
              <button type="button" className="btn btn-ghost mk-danger" onClick={() => setConfirmRemove(true)}>
                {t("settings.accounts.remove")}
              </button>
            )}
          </div>
        </div>
      )}
      {adding && <AccountSetup onClose={() => setAdding(false)} onAdded={() => setAdding(false)} />}
    </div>
  );
}

function Seg({ value, onChange, name }: { value: Security; onChange: (v: Security) => void; name: string }) {
  const { t } = useTranslation();
  return (
    <div className="field">
      <label>{t("mail.setup.security_")}</label>
      <div className="seg">
        {(["tls", "starttls", "none"] as Security[]).map((s) => (
          <label key={s} className="seg-opt">
            <input type="radio" name={name} checked={value === s} onChange={() => onChange(s)} />
            {t(`mail.setup.sec.${s}`)}
          </label>
        ))}
      </div>
    </div>
  );
}

/** Settings → Signatures: one signature per account, inserted in new mail, replies and forwards. */
export function SignatureSettings() {
  const { t } = useTranslation();
  const accounts = useAccounts();
  const [sel, setSel] = useState<string>("");
  const [saved, setSaved] = useState(false);
  const ed = useRef<HTMLDivElement>(null);
  const accountId = sel || accounts[0]?.id || "";

  useEffect(() => {
    if (!accountId) return;
    setSaved(false);
    void mail.signature(accountId).then((html) => ed.current && (ed.current.innerHTML = html));
  }, [accountId]);

  const fmt = (cmd: string) => {
    ed.current?.focus();
    document.execCommand(cmd);
  };

  return (
    <section>
      <h2 className="rk-settings-h">{t("settings.sections.signatures")}</h2>
      <p className="rk-settings-intro">{t("settings.signatures.intro")}</p>
      {accounts.length === 0 ? (
        <div className="mk-help">{t("settings.accounts.none")}</div>
      ) : (
        <div className="mk-sig">
          <div className="field">
            <label htmlFor="sig-acc">{t("mail.compose.from")}</label>
            <select id="sig-acc" className="input" value={accountId} onChange={(e) => setSel(e.target.value)}>
              {accounts.map((a) => (
                <option key={a.id} value={a.id}>
                  {a.email}
                </option>
              ))}
            </select>
          </div>
          <div className="mk-sig-editor">
            <div className="mk-c-toolbar">
              {[
                ["ph-text-b", "bold"],
                ["ph-text-italic", "italic"],
                ["ph-text-underline", "underline"],
              ].map(([icon, cmd]) => (
                <button key={cmd} type="button" className="mk-fmt" onMouseDown={(e) => e.preventDefault()} onClick={() => fmt(cmd)}>
                  <i className={`ph ${icon}`} />
                </button>
              ))}
            </div>
            <div
              ref={ed}
              className="mk-c-body mk-sig-body"
              contentEditable
              suppressContentEditableWarning
              role="textbox"
              aria-multiline
              aria-label={t("settings.sections.signatures")}
              onInput={() => setSaved(false)}
            />
          </div>
          <div className="mk-acc-actions">
            <button
              type="button"
              className="btn btn-primary"
              onClick={() => void mail.setSignature(accountId, ed.current?.innerHTML ?? "").then(() => setSaved(true))}
            >
              {t("settings.signatures.save")}
            </button>
            {saved && <span className="mk-help">{t("settings.accounts.saved")}</span>}
          </div>
        </div>
      )}
    </section>
  );
}
