import { useState } from "react";
import { useTranslation } from "react-i18next";
import { mail, type AccountConfig, type Check } from "./api";
import { cal } from "../calendar/api";

const none = { host: "", port: 0, security: "none" as const };

/** Calendar & contacts-only account (CalDAV / CardDAV: Nextcloud, Synology, Radicale, the Clear server…). */
export function DavSetup({ kind, onBack, onAdded }: { kind: "caldav" | "carddav"; onBack: () => void; onAdded: () => void }) {
  const { t } = useTranslation();
  const [url, setUrl] = useState("");
  const [user, setUser] = useState("");
  const [password, setPassword] = useState("");
  const [name, setName] = useState("");
  const [checks, setChecks] = useState<Check[] | null>(null);
  const [busy, setBusy] = useState<"" | "test" | "save">("");
  const [error, setError] = useState<string | null>(null);

  const cfg = (): AccountConfig => {
    const host = url.replace(/^https?:\/\//, "").split("/")[0];
    return {
      // The sign-in name labels the account (with the server when it isn't an address).
      email: user.includes("@") ? user.trim() : `${user.trim()}@${host}`,
      displayName: name.trim() || user.trim(),
      provider: "dav",
      username: user.trim(),
      imap: none,
      smtp: none,
      davUrl: /^https?:\/\//.test(url.trim()) ? url.trim() : `https://${url.trim()}`,
      protocol: "dav",
    };
  };
  const valid = url.trim() && user.trim() && password;

  const test = async () => {
    setBusy("test");
    setChecks(null);
    try {
      setChecks(await mail.test(cfg(), password));
    } finally {
      setBusy("");
    }
  };
  const add = async () => {
    setBusy("save");
    setError(null);
    try {
      await mail.addAccount(cfg(), password);
      onAdded();
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy("");
    }
  };

  return (
    <div className="mk-setup-form">
      <div className="mk-help">{t(`mail.setup.dav.intro.${kind}`)}</div>
      <div className="field">
        <label htmlFor="dav-url">{t("mail.setup.dav.url")}</label>
        <input id="dav-url" className="input" autoFocus placeholder="https://cloud.example.com/remote.php/dav/" value={url} onChange={(e) => setUrl(e.target.value)} />
        <div className="mk-help">{t("mail.setup.dav.urlHelp")}</div>
      </div>
      <div className="mk-setup-grid2">
        <div className="field">
          <label htmlFor="dav-user">{t("mail.setup.username")}</label>
          <input id="dav-user" className="input" autoComplete="off" value={user} onChange={(e) => setUser(e.target.value)} />
        </div>
        <div className="field">
          <label htmlFor="dav-pass">{t("mail.setup.password")}</label>
          <input id="dav-pass" className="input" type="password" autoComplete="off" value={password} onChange={(e) => setPassword(e.target.value)} />
        </div>
      </div>
      <div className="field">
        <label htmlFor="dav-name">{t("mail.setup.name")}</label>
        <input id="dav-name" className="input" value={name} onChange={(e) => setName(e.target.value)} />
      </div>
      {url.trim().startsWith("http://") && (
        <div className="mk-banner mk-banner-warn">
          <i className="ph ph-warning" />
          <span>{t("mail.setup.insecure")}</span>
        </div>
      )}
      <div className="mk-checks">
        <div className="mk-checks-title">{t("mail.setup.connectionTest")}</div>
        {!checks && busy !== "test" && <div className="mk-check mk-muted">{t("mail.setup.notTested")}</div>}
        {busy === "test" && (
          <div className="mk-check">
            <i className="ph ph-circle-notch mk-spin" />
            {t("mail.setup.testing")}
          </div>
        )}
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
      {error && <div className="mk-error">{error}</div>}
      <div className="mk-setup-actions">
        <button type="button" className="btn btn-secondary" onClick={onBack}>
          {t("common.back")}
        </button>
        <button type="button" className="btn btn-secondary" disabled={!valid || !!busy} onClick={() => void test()}>
          {t("mail.setup.test")}
        </button>
        <button type="button" className="btn btn-primary" disabled={!valid || !!busy} onClick={() => void add()}>
          {busy === "save" ? t("mail.setup.saving") : t("mail.setup.save")}
        </button>
      </div>
    </div>
  );
}

/** Read-only calendar from an ICS / webcal link (holidays, a published calendar). */
export function IcsSetup({ onBack, onAdded }: { onBack: () => void; onAdded: () => void }) {
  const { t } = useTranslation();
  const [url, setUrl] = useState("");
  const [name, setName] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const add = async () => {
    setBusy(true);
    setError(null);
    try {
      const u = url.trim().replace(/^webcals?:\/\//, "https://");
      await cal.addSubscription(u, name.trim() || u.replace(/^https?:\/\//, "").split("/")[0]);
      onAdded();
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };
  return (
    <div className="mk-setup-form">
      <div className="mk-help">{t("mail.setup.ics.intro")}</div>
      <div className="field">
        <label htmlFor="ics-url">{t("mail.setup.ics.url")}</label>
        <input id="ics-url" className="input" autoFocus placeholder="https://… .ics / webcal://…" value={url} onChange={(e) => setUrl(e.target.value)} />
      </div>
      <div className="field">
        <label htmlFor="ics-name">{t("mail.setup.ics.name")}</label>
        <input id="ics-name" className="input" value={name} onChange={(e) => setName(e.target.value)} />
      </div>
      {error && <div className="mk-error">{error}</div>}
      <div className="mk-setup-actions">
        <button type="button" className="btn btn-secondary" onClick={onBack}>
          {t("common.back")}
        </button>
        <button type="button" className="btn btn-primary" disabled={!/^(https?|webcals?):\/\/\S+/.test(url.trim()) || busy} onClick={() => void add()}>
          {busy ? t("mail.setup.saving") : t("mail.setup.ics.subscribe")}
        </button>
      </div>
    </div>
  );
}
