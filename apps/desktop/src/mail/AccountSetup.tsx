import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { mail, type AccountConfig, type Check, type Detected, type Pop3Options, type Security } from "./api";
import { OAuthPanel, type OAuthProvider } from "./OAuthPanel";
import { DavSetup, IcsSetup } from "./DavSetup";
import { open } from "@tauri-apps/plugin-dialog";
import { live } from "./api";
import { tools } from "../tools/api";
import { invoke } from "@tauri-apps/api/core";
import { openUrl } from "@tauri-apps/plugin-opener";

const GOOGLE_APP_PASSWORDS = "https://myaccount.google.com/apppasswords";

const IMPORT_EXT = ["pst", "ost", "olm", "mbox", "mbx", "eml", "msg", "oft", "rka", "ics", "vcf", "csv"];

const PROVIDERS: [string, string, string, string][] = [
  // [id, monogram, name, protocols] — monograms until official logos are added per brand guidelines.
  ["gmail", "G", "Gmail / Google Workspace", "Sign in with Google · IMAP"],
  ["microsoft", "MS", "Microsoft 365 / Exchange Online", "Sign in with Microsoft · mail, calendar, rules"],
  ["outlook", "O", "Outlook.com / Hotmail", "Sign in with Microsoft · mail, calendar, rules"],
  ["icloud", "iC", "iCloud Mail (Apple)", "App password · IMAP"],
  ["yahoo", "Y!", "Yahoo Mail", "App password · IMAP"],
  ["proton", "P", "Proton Mail", "Proton Bridge · IMAP/SMTP"],
  ["fastmail", "F", "Fastmail", "App password · IMAP"],
  ["zoho", "Z", "Zoho Mail", "App password · IMAP"],
  ["gmx", "GMX", "GMX / Web.de / AOL", "IMAP · SMTP"],
];

const MANUAL: [string, string, string, string][] = [
  ["imap", "ph-tray-arrow-down", "IMAP / SMTP", "Any standard server"],
  ["pop3", "ph-download-simple", "POP3 / SMTP", "Download & optionally delete"],
  ["jmap", "ph-lightning", "JMAP", "Fastmail, Stalwart and other JMAP servers"],
  ["exchange", "ph-buildings", "Exchange on-premises", "Your company's Exchange server (EWS)"],
  ["caldav", "ph-calendar-dots", "CalDAV calendar", "Nextcloud, Synology, Radicale"],
  ["carddav", "ph-address-book-tabs", "CardDAV contacts", "Any CardDAV server"],
  ["ics", "ph-link", "Calendar subscription", "ICS / webcal URL, read-only"],
];

const EXAMPLE: Record<string, string> = { gmail: "name@gmail.com", icloud: "name@icloud.com", yahoo: "name@yahoo.com" };

type Step = "pick" | "form" | "caldav" | "carddav" | "ics";

/** Add an account (Mail 3a) → details + connection test (Mail 3b). */
export function AccountSetup({ onClose, onAdded }: { onClose: () => void; onAdded: () => void; closable?: boolean }) {
  const { t } = useTranslation();
  useEffect(() => {
    const esc = (e: globalThis.KeyboardEvent) => e.key === "Escape" && onClose();
    window.addEventListener("keydown", esc);
    return () => window.removeEventListener("keydown", esc);
  }, [onClose]);
  const [step, setStep] = useState<Step>("pick");
  const [email, setEmail] = useState("");
  const [name, setName] = useState("");
  const [password, setPassword] = useState("");
  const [detected, setDetected] = useState<Detected | null>(null);
  const [cfg, setCfg] = useState<AccountConfig | null>(null);
  const [checks, setChecks] = useState<Check[] | null>(null);
  const [busy, setBusy] = useState<"" | "detect" | "test" | "save">("");
  const [error, setError] = useState<string | null>(null);
  const [hint, setHint] = useState<string>("");
  const [usePassword, setUsePassword] = useState(false);
  // Browser sign-in needs Clear's own Google registration; until it exists, Gmail uses an app password.
  const [googleOAuth, setGoogleOAuth] = useState<boolean | null>(live ? null : true);
  useEffect(() => {
    if (live) void invoke<boolean>("oauth_available", { provider: "google" }).then(setGoogleOAuth, () => setGoogleOAuth(false));
  }, []);
  const pop3 = hint === "pop3";
  const jmap = hint === "jmap";
  // Exchange Web Services: one HTTPS server, Windows login; no IMAP/SMTP fields.
  const ews = cfg?.protocol === "ews";
  const ewsConfig = (c: AccountConfig): AccountConfig => ({
    ...c,
    protocol: "ews",
    provider: "exchange",
    imap: { host: c.protocol === "ews" ? c.imap.host : `mail.${email.trim().split("@")[1] ?? ""}`, port: 443, security: "tls" },
    smtp: { host: c.protocol === "ews" ? c.imap.host : `mail.${email.trim().split("@")[1] ?? ""}`, port: 443, security: "tls" },
  });
  const imapConfig = (c: AccountConfig): AccountConfig => ({
    ...c,
    protocol: "imap",
    imap: { host: c.imap.host, port: 993, security: "tls" },
    smtp: { host: c.imap.host, port: 587, security: "starttls" },
  });
  const [pop3Opts, setPop3Opts] = useState<Pop3Options>({ leaveOnServer: true, deleteAfterDays: null });
  // Gmail / Google Workspace and Microsoft 365 / Outlook.com sign in on the provider's own page.
  const detectedProvider = detected?.config.provider;
  // The detected provider wins; when detection finds nothing specific, the tile the user picked counts.
  const fromHint: OAuthProvider | null = hint === "gmail" ? "google" : hint === "microsoft" || hint === "outlook" ? "microsoft" : null;
  const oauthFor: OAuthProvider | null =
    detectedProvider === "gmail" ? "google"
    : detectedProvider === "microsoft" ? "microsoft"
    : !detectedProvider || detectedProvider === "generic" ? fromHint
    : null;
  const googleAppPassword = oauthFor === "google" && googleOAuth === false;
  // Own Google client (Desktop app OAuth client from Google Cloud) turns browser sign-in on.
  const [ownClient, setOwnClient] = useState<{ clientId: string; clientSecret: string; tenant: string } | null>(null);
  const [showServers, setShowServers] = useState(false);
  const saveOwnClient = async () => {
    if (!ownClient?.clientId.trim()) return;
    try {
      await invoke("oauth_client_set", { provider: "google", client: { ...ownClient, clientId: ownClient.clientId.trim(), clientSecret: ownClient.clientSecret.trim() } });
      setOwnClient(null);
      setGoogleOAuth(true);
      setUsePassword(false);
      if (!detected && /^[^\s@]+@[^\s@]+\.[^\s@]+$/.test(email.trim())) void detect();
    } catch (e) {
      setError(String(e));
    }
  };
  const badGooglePassword = (d: string) => googleAppPassword && /AUTHENTICATIONFAILED|BadCredentials|535|Invalid credentials/i.test(d);
  const oauthMode = !!oauthFor && !usePassword && !googleAppPassword;

  const detect = async () => {
    if (!/^[^\s@]+@[^\s@]+\.[^\s@]+$/.test(email.trim())) return setError(t("mail.setup.invalidEmail"));
    setError(null);
    setBusy("detect");
    try {
      const d = await mail.detect(email.trim());
      setDetected(d);
      setCfg(
        hint === "jmap"
          ? {
              ...d.config,
              displayName: name,
              protocol: "jmap",
              // Fastmail's JMAP API; other servers usually answer on the mail host (HTTPS).
              imap: { host: d.config.provider === "fastmail" ? "api.fastmail.com" : d.config.imap.host, port: 443, security: "tls" },
            }
          : hint === "pop3"
          ? {
              ...d.config,
              displayName: name,
              protocol: "pop3",
              // POP3 usually lives next to IMAP: pop.<domain> on 995 (TLS) or 110 (STARTTLS).
              imap: { host: d.config.imap.host.replace(/^(imap|mail)\./, "pop.") || `pop.${email.split("@")[1]}`, port: 995, security: "tls" },
            }
          : hint === "exchange"
          ? { ...ewsConfig(d.config), displayName: name }
          : { ...d.config, displayName: name },
      );
      setChecks(null);
    } finally {
      setBusy("");
    }
  };

  const test = async () => {
    if (!cfg) return;
    setBusy("test");
    setChecks(null);
    try {
      setChecks(await mail.test({ ...cfg, displayName: name }, password));
    } finally {
      setBusy("");
    }
  };

  const saveAccount = async () => {
    if (!cfg) return;
    setBusy("save");
    setError(null);
    try {
      const acc = await mail.addAccount({ ...cfg, displayName: name.trim() || cfg.email.split("@")[0] }, password);
      if (cfg.protocol === "pop3") await mail.setPop3Options(acc.id, pop3Opts);
      onAdded();
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy("");
    }
  };

  const server = (which: "imap" | "smtp", field: "host" | "port" | "security", v: string) =>
    cfg && setCfg({ ...cfg, [which]: { ...cfg[which], [field]: field === "port" ? Number(v) || 0 : v } });

  const allOk = checks?.every((c) => c.ok);

  // Import from file: an Outlook data file / mailbox becomes a local archive named after the file
  // (like opening a .pst in Outlook); calendars and contacts go to Calendar and People.
  const importFile = async () => {
    setError(null);
    const p = await open({ multiple: false, filters: [{ name: t("mail.setup.importFilter"), extensions: IMPORT_EXT }] });
    if (!p || Array.isArray(p)) return;
    const file = p.split(/[\\/]/).pop() ?? p;
    const ext = (file.split(".").pop() ?? "").toLowerCase();
    try {
      let target: string | null = null;
      if (!["ics", "vcf", "csv"].includes(ext)) {
        const base = file.replace(/\.[^.]+$/, "") || "Import";
        const taken = new Set((await mail.accounts()).filter((a) => a.protocol === "local").map((a) => a.email.toLowerCase()));
        let name = base;
        for (let i = 2; taken.has(name.toLowerCase()); i++) name = `${base} (${i})`;
        target = (await mail.createArchive(name)).id;
      }
      await tools.importStart(p, target, true);
      onAdded();
    } catch (e) {
      setError(String(e));
    }
  };

  return (
    <div className="dialog-backdrop mk-setup-backdrop">
      <div className="mk-setup">
        <div className="mk-setup-head">
          <div>
            <div className="mk-setup-title">{t("mail.setup.title")}</div>
            <div className="mk-setup-sub">{t("mail.setup.subtitle")}</div>
          </div>
          <button type="button" className="mk-icon" aria-label={t("common.close")} title={`${t("common.close")} (Esc)`} onClick={onClose}>
            <i className="ph ph-x" />
          </button>
        </div>

        {step === "pick" && (
          <>
            <div className="mk-provider-grid">
              {PROVIDERS.map(([id, mono, pname, proto]) => (
                <button
                  key={id}
                  type="button"
                  className="mk-provider"
                  onClick={() => {
                    setHint(id);
                    setStep("form");
                  }}
                >
                  <span className="mk-mono">{mono}</span>
                  <span className="mk-provider-text">
                    <span className="mk-provider-name">{pname}</span>
                    <span className="mk-provider-proto">{id === "gmail" && googleOAuth === false ? t("mail.setup.gmailAppPasswordProto") : proto}</span>
                  </span>
                </button>
              ))}
            </div>
            <div className="rk-label">{t("mail.setup.manual")}</div>
            <div className="mk-provider-grid">
              {MANUAL.map(([id, icon, mname, sub]) => (
                <button
                  key={id}
                  type="button"
                  className="mk-manual"
                  onClick={() => {
                    if (id === "caldav" || id === "carddav" || id === "ics") return setStep(id);
                    setHint(id === "pop3" || id === "exchange" || id === "jmap" ? id : "imap");
                    setStep("form");
                  }}
                >
                  <i className={`ph ${icon}`} />
                  <span className="mk-provider-text">
                    <span>{mname}</span>
                    <span className="mk-provider-proto">{sub}</span>
                  </span>
                </button>
              ))}
            </div>
            {error && <div className="mk-c-error">{error}</div>}
            <div className="mk-setup-foot">
              <i className="ph ph-lock-key" />
              <span>{t("mail.setup.security")}</span>
              <span className="mk-setup-actions">
                <button type="button" className="btn btn-secondary" disabled={!live} title={t("mail.setup.importHint")} onClick={() => void importFile()}>
                  {t("mail.setup.import")}
                </button>
                <button type="button" className="btn btn-primary" onClick={() => setStep("form")}>
                  {t("mail.setup.detect")}
                </button>
              </span>
            </div>
          </>
        )}

        {(step === "caldav" || step === "carddav") && <DavSetup kind={step} onBack={() => setStep("pick")} onAdded={onAdded} />}
        {step === "ics" && <IcsSetup onBack={() => setStep("pick")} onAdded={onAdded} />}

        {step === "form" && (
          <div className="mk-setup-form">
            {hint === "exchange" && <div className="mk-help">{t("mail.setup.exchangeNote")}</div>}
            <div className="mk-setup-grid2">
              <div className="field">
                <label htmlFor="mk-email">{t("mail.setup.email")}</label>
                <input
                  id="mk-email"
                  className="input"
                  type="email"
                  autoFocus
                  placeholder={EXAMPLE[hint] ?? "name@company.com"}
                  value={email}
                  onChange={(e) => {
                    setEmail(e.target.value);
                    setDetected(null);
                    setCfg(null);
                  }}
                  onKeyDown={(e) => e.key === "Enter" && void detect()}
                />
              </div>
              <div className="field">
                <label htmlFor="mk-name">{t("mail.setup.name")}</label>
                <input id="mk-name" className="input" value={name} placeholder="Andrei Popescu" onChange={(e) => setName(e.target.value)} />
              </div>
            </div>
            {oauthMode && !detected && (
              <div className="mk-setup-actions">
                <button type="button" className="btn btn-secondary" onClick={() => setStep("pick")}>
                  {t("common.back")}
                </button>
                <button type="button" className="btn btn-primary" disabled={busy === "detect"} onClick={() => void detect()}>
                  {busy === "detect" ? t("mail.setup.detecting") : t("mail.setup.continue")}
                </button>
              </div>
            )}
            {oauthMode && detected && oauthFor && (
              <OAuthPanel key={`${oauthFor}${email}`} provider={oauthFor} email={email} name={name} autoStart onAdded={onAdded} onUsePassword={() => setUsePassword(true)} />
            )}
            {!oauthMode && (
            <>
            {googleAppPassword && (
              <div className="mk-help">
                {t("mail.setup.gmailAppPassword")}{" "}
                <button type="button" className="mk-link" onClick={() => live && void openUrl(GOOGLE_APP_PASSWORDS)}>
                  {t("mail.setup.gmailAppPasswordOpen")}
                </button>
                {" · "}
                <button type="button" className="mk-link" onClick={() => setOwnClient(ownClient ? null : { clientId: "", clientSecret: "", tenant: "" })}>
                  {t("mail.setup.gmailOwnClient")}
                </button>
              </div>
            )}
            {googleAppPassword && ownClient && (
              <div className="mk-own-client">
                <div className="mk-help">{t("mail.setup.gmailOwnClientHint")}</div>
                <div className="mk-setup-grid2">
                  <div className="field">
                    <label htmlFor="mk-gid">{t("mail.setup.gmailClientId")}</label>
                    <input id="mk-gid" className="input" autoComplete="off" value={ownClient.clientId} placeholder="…apps.googleusercontent.com" onChange={(e) => setOwnClient({ ...ownClient, clientId: e.target.value })} />
                  </div>
                  <div className="field">
                    <label htmlFor="mk-gsec">{t("mail.oauth.secret")}</label>
                    <input id="mk-gsec" className="input" type="password" autoComplete="off" value={ownClient.clientSecret} onChange={(e) => setOwnClient({ ...ownClient, clientSecret: e.target.value })} />
                  </div>
                </div>
                <div className="mk-setup-actions">
                  <button type="button" className="btn btn-primary" disabled={!live || !ownClient.clientId.trim()} onClick={() => void saveOwnClient()}>
                    {t("mail.setup.gmailOwnClientSave")}
                  </button>
                </div>
              </div>
            )}
            {usePassword && oauthFor && !googleAppPassword && (
              <button type="button" className="mk-link" onClick={() => setUsePassword(false)}>
                {t("mail.oauth.useBrowser", { provider: oauthFor === "google" ? "Google" : "Microsoft" })}
              </button>
            )}
            <div className="field">
              <label htmlFor="mk-pass">{googleAppPassword || detected?.auth === "app-password" ? t("mail.setup.appPassword") : t("mail.setup.password")}</label>
              <input id="mk-pass" className="input" type="password" autoComplete="off" value={password} onChange={(e) => setPassword(googleAppPassword ? e.target.value.replace(/\s+/g, "") : e.target.value)} />
              {detected?.note && !(googleAppPassword && detected.note === "gmail") && <div className="mk-help">{t(`mail.setup.notes.${detected.note}`, { defaultValue: "" })}</div>}
            </div>

            {!cfg && (
              <div className="mk-setup-actions">
                <button type="button" className="btn btn-secondary" onClick={() => setStep("pick")}>
                  {t("common.back")}
                </button>
                <button type="button" className="btn btn-primary" disabled={busy === "detect"} onClick={() => void detect()}>
                  {busy === "detect" ? t("mail.setup.detecting") : t("mail.setup.continue")}
                </button>
              </div>
            )}

            {cfg && (
              <>
                {googleAppPassword && !showServers ? (
                  <button type="button" className="mk-link" onClick={() => setShowServers(true)}>
                    {t("mail.setup.showServers")}
                  </button>
                ) : (
                <>
                <div className="mk-help">
                  {t(`mail.setup.source.${detected?.source ?? "none"}`)}
                </div>
                {ews ? (
                <div className="field">
                  <label htmlFor="mk-ews">{t("mail.setup.ewsServer")}</label>
                  <input id="mk-ews" className="input" value={cfg.imap.host} onChange={(e) => setCfg({ ...cfg, imap: { ...cfg.imap, host: e.target.value }, smtp: { ...cfg.smtp, host: e.target.value } })} />
                </div>
                ) : (
                <div className="mk-server-grid">
                  <div className="field">
                    <label htmlFor="mk-imap">{t(pop3 ? "mail.setup.pop3Server" : jmap ? "mail.setup.jmapServer" : "mail.setup.imapServer")}</label>
                    <input id="mk-imap" className="input" value={cfg.imap.host} onChange={(e) => server("imap", "host", e.target.value)} />
                  </div>
                  <div className="field">
                    <label>{t("mail.setup.port")}</label>
                    <input aria-label="IMAP port" className="input" inputMode="numeric" value={cfg.imap.port} onChange={(e) => server("imap", "port", e.target.value)} />
                  </div>
                  <SecuritySeg value={cfg.imap.security} onChange={(v) => server("imap", "security", v)} name="imap-sec" />
                  <div className="field">
                    <label htmlFor="mk-smtp">{t("mail.setup.smtpServer")}</label>
                    <input id="mk-smtp" className="input" value={cfg.smtp.host} onChange={(e) => server("smtp", "host", e.target.value)} />
                  </div>
                  <div className="field">
                    <label>{t("mail.setup.port")}</label>
                    <input aria-label="SMTP port" className="input" inputMode="numeric" value={cfg.smtp.port} onChange={(e) => server("smtp", "port", e.target.value)} />
                  </div>
                  <SecuritySeg value={cfg.smtp.security} onChange={(v) => server("smtp", "security", v)} name="smtp-sec" />
                </div>
                )}
                <div className="field">
                  <label htmlFor="mk-user">{t("mail.setup.username")}</label>
                  <input id="mk-user" className="input" value={cfg.username} onChange={(e) => setCfg({ ...cfg, username: e.target.value })} />
                </div>
                {ews && <div className="mk-help">{t("mail.setup.ewsHint")}</div>}
                {(ews || hint === "exchange") && (
                  <button type="button" className="mk-link" onClick={() => { setCfg(ews ? imapConfig(cfg) : ewsConfig(cfg)); setChecks(null); }}>
                    {t(ews ? "mail.setup.useImap" : "mail.setup.useEws")}
                  </button>
                )}
                </>
                )}
                {jmap && <div className="mk-help">{t("mail.setup.jmapHint")}</div>}
                {pop3 && (
                  <div className="mk-pop3-opts">
                    <label className="ck-check">
                      <input type="checkbox" checked={pop3Opts.leaveOnServer} onChange={(e) => setPop3Opts({ ...pop3Opts, leaveOnServer: e.target.checked })} />
                      {t("mail.setup.pop3.leave")}
                    </label>
                    {pop3Opts.leaveOnServer && (
                      <label className="mk-pop3-days">
                        {t("mail.setup.pop3.deleteAfter")}
                        <select
                          className="input"
                          value={pop3Opts.deleteAfterDays ?? ""}
                          onChange={(e) => setPop3Opts({ ...pop3Opts, deleteAfterDays: e.target.value ? Number(e.target.value) : null })}
                        >
                          <option value="">{t("mail.setup.pop3.never")}</option>
                          {[7, 14, 30, 90, 365].map((d) => (
                            <option key={d} value={d}>
                              {t("mail.setup.pop3.days", { count: d })}
                            </option>
                          ))}
                        </select>
                      </label>
                    )}
                    <div className="mk-help">{t("mail.setup.pop3.hint")}</div>
                  </div>
                )}
                {(cfg.imap.security === "none" || cfg.smtp.security === "none") && (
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
                        {!c.ok && badGooglePassword(c.detail) ? (
                          <>
                            {t(`mail.setup.checks.${c.label}`, { detail: "" }).replace(/[\s·:]+$/, "")}
                            <span className="mk-check-err">{t("mail.setup.gmailBadPassword")}</span>
                          </>
                        ) : (
                          <>
                            {t(`mail.setup.checks.${c.label}`, { detail: c.detail })}
                            {!c.ok && <span className="mk-check-err">{c.detail}</span>}
                          </>
                        )}
                        {!c.ok && /UnknownIssuer|self.signed|certificate/i.test(c.detail) && <span className="mk-check-err">{t("security.servers.setupHint")}</span>}
                      </span>
                      <span className="mk-muted">{c.ok ? `${c.ms} ms` : ""}</span>
                    </div>
                  ))}
                </div>
                {error && <div className="mk-c-error">{error}</div>}
                <div className="mk-setup-actions">
                  <button type="button" className="btn btn-secondary" onClick={() => setStep("pick")}>
                    {t("common.back")}
                  </button>
                  <span className="mk-muted mk-setup-keep">{t("mail.setup.offline")}</span>
                  <button type="button" className="btn btn-secondary" disabled={!!busy || !password} onClick={() => void test()}>
                    {checks ? t("mail.setup.testAgain") : t("mail.setup.test")}
                  </button>
                  <button type="button" className="btn btn-primary" disabled={!!busy || !allOk} title={allOk ? undefined : t("mail.setup.testFirst")} onClick={() => void saveAccount()}>
                    {busy === "save" ? t("mail.setup.saving") : t("mail.setup.save")}
                  </button>
                </div>
              </>
            )}
            </>
            )}
          </div>
        )}
      </div>
    </div>
  );
}

function SecuritySeg({ value, onChange, name }: { value: Security; onChange: (v: Security) => void; name: string }) {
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
