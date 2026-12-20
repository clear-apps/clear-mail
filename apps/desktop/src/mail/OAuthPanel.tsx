import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { invoke } from "@tauri-apps/api/core";
import { live, mail, type Check } from "./api";

interface OAuthClient { clientId: string; clientSecret: string; tenant: string }
export type OAuthProvider = "microsoft" | "google";

/**
 * Sign in with Google / Microsoft in the browser (OAuth 2 + PKCE): Clear never sees the password.
 * Uses Clear's built-in app registration; an organisation can use its own (Advanced).
 */
export function OAuthPanel({
  provider,
  email,
  name,
  autoStart,
  onAdded,
  onUsePassword,
}: {
  provider: OAuthProvider;
  email: string;
  name: string;
  autoStart?: boolean;
  onAdded: () => void;
  onUsePassword?: () => void;
}) {
  const { t } = useTranslation();
  const label = provider === "microsoft" ? "Microsoft" : "Google";
  const [available, setAvailable] = useState<boolean | null>(null);
  const [busy, setBusy] = useState<"" | "browser" | "test" | "save">("");
  const [checks, setChecks] = useState<Check[] | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const [advanced, setAdvanced] = useState(false);
  const [own, setOwn] = useState<OAuthClient>({ clientId: "", clientSecret: "", tenant: "" });
  const started = useRef(false);
  const attempt = useRef(0);

  const load = async () => {
    if (!live) return setAvailable(true);
    setAvailable(await invoke<boolean>("oauth_available", { provider }));
    setOwn(await invoke<OAuthClient>("oauth_client_get", { provider }));
  };
  useEffect(() => {
    void load();
  }, [provider]); // eslint-disable-line react-hooks/exhaustive-deps

  const signIn = async () => {
    if (!/^[^\s@]+@[^\s@]+\.[^\s@]+$/.test(email.trim())) return setErr(t("mail.setup.invalidEmail"));
    const mine = ++attempt.current;
    setErr(null);
    setChecks(null);
    setBusy("browser");
    if (!live) return; // design preview: stay on "continue in your browser"
    try {
      const flow = await invoke<string>("oauth_begin", { provider, email: email.trim() });
      const secret = await invoke<string>("oauth_finish", { flowId: flow });
      if (mine !== attempt.current) return; // cancelled meanwhile
      setBusy("test");
      const d = await mail.detect(email.trim());
      const cfg = { ...d.config, displayName: name.trim() || email.split("@")[0], provider: provider === "google" ? "gmail" : "microsoft", username: email.trim() };
      const res = await mail.test(cfg, secret);
      setChecks(res);
      if (!res.every((c) => c.ok)) return setBusy("");
      setBusy("save");
      await mail.addAccount(cfg, secret);
      onAdded();
    } catch (e) {
      if (mine === attempt.current) {
        setErr(String(e));
        setBusy("");
      }
    }
  };

  // Next on the email step goes straight to the provider's sign-in page.
  useEffect(() => {
    if (autoStart && available && !started.current) {
      started.current = true;
      void signIn();
    }
  }, [autoStart, available]); // eslint-disable-line react-hooks/exhaustive-deps

  if (available === null) return null;

  return (
    <div className="mk-oauth">
      {!available ? (
        <div className="mk-banner mk-banner-warn">
          <i className="ph ph-info" />
          <span>{t(provider === "google" ? "mail.oauth.notConfiguredGoogle" : "mail.oauth.notConfiguredMicrosoft")}</span>
        </div>
      ) : busy === "browser" ? (
        <div className="mk-oauth-wait" role="status">
          <i className="ph ph-circle-notch mk-spin" />
          <span>{t("mail.oauth.browserOpened", { provider: label })}</span>
          <button
            type="button"
            className="btn btn-ghost"
            onClick={() => {
              attempt.current++;
              setBusy("");
            }}
          >
            {t("mail.oauth.cancel")}
          </button>
        </div>
      ) : (
        <>
          <div className="mk-help">{t("mail.oauth.how", { provider: label })}</div>
          <div className="mk-setup-actions">
            <button type="button" className="btn btn-primary mk-oauth-btn" disabled={!!busy} onClick={() => void signIn()}>
              <i className="ph ph-sign-in" />
              {busy === "test" ? t("mail.setup.testing") : busy === "save" ? t("mail.setup.saving") : err ? t("mail.oauth.retry") : t("mail.oauth.continueWith", { provider: label })}
            </button>
          </div>
        </>
      )}

      {checks && (
        <div className="mk-checks">
          {checks.map((c) => (
            <div key={c.label} className="mk-check" data-ok={c.ok}>
              <i className={`ph ${c.ok ? "ph-check-circle" : "ph-x-circle"}`} />
              <span className="mk-check-label">
                {t(`mail.setup.checks.${c.label}`, { detail: c.detail })}
                {!c.ok && <span className="mk-check-err">{c.detail}</span>}
              </span>
            </div>
          ))}
        </div>
      )}
      {err && <div className="mk-c-error">{err}</div>}

      <div className="mk-oauth-links">
        {provider === "google" && onUsePassword && (
          <button type="button" className="mk-link" onClick={onUsePassword}>
            {t("mail.oauth.usePassword")}
          </button>
        )}
        <button type="button" className="mk-link" aria-expanded={advanced} onClick={() => setAdvanced((v) => !v)}>
          {t("mail.oauth.advanced")}
        </button>
      </div>
      {advanced && (
        <div className="mk-oauth-adv">
          <div className="mk-help">{t("mail.oauth.advancedHint")}</div>
          <div className="mk-setup-grid2">
            <div className="field">
              <label htmlFor="oa-id">{t("mail.oauth.clientId")}</label>
              <input id="oa-id" className="input" value={own.clientId} onChange={(e) => setOwn({ ...own, clientId: e.target.value })} />
            </div>
            {provider === "microsoft" ? (
              <div className="field">
                <label htmlFor="oa-tenant">{t("mail.oauth.tenant")}</label>
                <input id="oa-tenant" className="input" placeholder="common" value={own.tenant} onChange={(e) => setOwn({ ...own, tenant: e.target.value })} />
              </div>
            ) : (
              <div className="field">
                <label htmlFor="oa-secret">{t("mail.oauth.secret")}</label>
                <input id="oa-secret" className="input" value={own.clientSecret} onChange={(e) => setOwn({ ...own, clientSecret: e.target.value })} />
              </div>
            )}
          </div>
          <div className="mk-setup-actions">
            <button
              type="button"
              className="btn btn-secondary"
              disabled={!live}
              onClick={async () => {
                await invoke("oauth_client_set", { provider, client: own });
                setAdvanced(false);
                await load();
              }}
            >
              {t("mail.oauth.saveConnector")}
            </button>
          </div>
        </div>
      )}
    </div>
  );
}
