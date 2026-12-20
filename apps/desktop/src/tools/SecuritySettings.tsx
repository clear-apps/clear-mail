import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { open, save } from "@tauri-apps/plugin-dialog";
import { live, mail, type Account } from "../mail/api";
import { secApi, shortFingerprint, type AccountCrypto, type CryptoKind, type KeyRecord, type ServerCert } from "../mail/security";

const date = (s: number | null) => (s ? new Date(s * 1000).toLocaleDateString("en-GB") : "");

/** Settings › Security: own certificates / keys per account, defaults, and other people's keys (M16). */
export function SecuritySettings() {
  const { t } = useTranslation();
  const [accounts, setAccounts] = useState<Account[]>([]);
  const [acc, setAcc] = useState("");
  const [st, setSt] = useState<AccountCrypto | null>(null);
  const [keys, setKeys] = useState<KeyRecord[]>([]);
  const [busy, setBusy] = useState(false);
  const [msg, setMsg] = useState<{ tone: "ok" | "err"; text: string } | null>(null);
  const [pending, setPending] = useState<{ path: string; password: string } | null>(null);
  const [confirm, setConfirm] = useState<KeyRecord | null>(null);
  const [filter, setFilter] = useState("");
  const [serverCerts, setServerCerts] = useState<ServerCert[]>([]);
  useEffect(() => {
    void secApi.serverCerts().then(setServerCerts);
  }, []);
  const addServerCert = () =>
    run(async () => {
      if (!live) {
        await secApi.addServerCert("");
        return setServerCerts(await secApi.serverCerts());
      }
      const p = await open({ multiple: false, title: t("security.servers.import"), filters: [{ name: t("security.servers.fileTypes"), extensions: ["crt", "cer", "pem", "der"] }] });
      if (typeof p === "string") {
        await secApi.addServerCert(p);
        setServerCerts(await secApi.serverCerts());
        setMsg({ tone: "ok", text: t("security.servers.added") });
      }
    });

  const reload = async (id = acc) => {
    setKeys(await secApi.keys());
    if (id) setSt(await secApi.settings(id));
  };
  useEffect(() => {
    void mail.accounts().then((a) => {
      setAccounts(a);
      setAcc((x) => x || a[0]?.id || "");
    });
  }, []);
  useEffect(() => {
    if (acc) void reload(acc);
  }, [acc]); // eslint-disable-line react-hooks/exhaustive-deps

  const account = accounts.find((a) => a.id === acc);
  const email = account?.email.toLowerCase() ?? "";
  const ownFor = (kind: CryptoKind) => {
    const seen = new Set<string>();
    return keys.filter((k) => k.own && k.kind === kind && k.email === email && !seen.has(k.fingerprint) && seen.add(k.fingerprint));
  };
  const others = keys.filter((k) => !k.own && (!filter || `${k.email} ${k.name}`.toLowerCase().includes(filter.toLowerCase())));

  const update = async (patch: Partial<AccountCrypto>) => {
    if (!st) return;
    const next = { ...st, ...patch };
    setSt(next);
    await secApi.saveSettings(acc, next);
  };

  const run = async (f: () => Promise<void>) => {
    setBusy(true);
    setMsg(null);
    try {
      await f();
    } catch (e) {
      setMsg({ tone: "err", text: String(e) });
    } finally {
      setBusy(false);
    }
  };

  const importFile = async (path: string, password?: string) => {
    try {
      const got = await secApi.import(path, password);
      setPending(null);
      setMsg({ tone: "ok", text: t("security.settings.imported", { count: new Set(got.map((k) => k.fingerprint)).size }) });
      await reload();
    } catch (e) {
      if (String(e).includes("password-required")) setPending({ path, password: "" });
      else throw e;
    }
  };
  const pick = (own: boolean) =>
    run(async () => {
      if (!live) return setMsg({ tone: "err", text: t("security.settings.desktopOnly") });
      const p = await open({
        multiple: false,
        title: t(own ? "security.settings.importOwn" : "security.settings.importOther"),
        filters: [{ name: t("security.settings.fileTypes"), extensions: ["p12", "pfx", "asc", "gpg", "pgp", "key", "cer", "crt", "pem", "der"] }],
      });
      if (typeof p === "string") await importFile(p);
    });
  const exportKey = (k: KeyRecord) =>
    run(async () => {
      if (!live) return;
      const name = await secApi.exportName(k.kind, k.fingerprint);
      const dest = await save({ defaultPath: name, title: t("security.settings.export") });
      if (dest) {
        await secApi.export(k.kind, k.fingerprint, dest);
        setMsg({ tone: "ok", text: t("security.settings.exported") });
      }
    });

  const ownBlock = (kind: CryptoKind) => {
    const own = ownFor(kind);
    const current = kind === "pgp" ? st?.pgp : st?.smime;
    return (
      <div className="sec-own">
        <div className="sec-own-head">
          <i className={`ph ${kind === "smime" ? "ph-certificate" : "ph-key"}`} />
          <div>
            <div className="sec-own-title">{t(`security.settings.own.${kind}`)}</div>
            <div className="sec-own-sub">{t(`security.settings.ownHint.${kind}`)}</div>
          </div>
        </div>
        {own.length === 0 ? (
          <div className="sec-own-empty">{t("security.settings.none")}</div>
        ) : (
          own.map((k) => (
            <label key={k.fingerprint} className="sec-own-key">
              <input type="radio" name={`own-${kind}`} checked={current === k.fingerprint} onChange={() => void update(kind === "pgp" ? { pgp: k.fingerprint } : { smime: k.fingerprint })} />
              <span className="sec-own-main">
                <span>{k.name || k.email}</span>
                <span className="sec-fp" title={shortFingerprint(k.fingerprint, true)}>
                  {shortFingerprint(k.fingerprint)}
                  {k.expires ? ` · ${t("security.settings.expires", { date: date(k.expires) })}` : ""}
                </span>
              </span>
              <button type="button" className="btn btn-ghost" onClick={() => exportKey(k)} title={t("security.settings.exportHint")}>
                {t("security.settings.share")}
              </button>
              <button type="button" className="mk-icon" aria-label={t("security.settings.delete")} onClick={() => setConfirm(k)}>
                <i className="ph ph-trash" />
              </button>
            </label>
          ))
        )}
        <div className="tl-actions">
          {kind === "pgp" && (
            <button type="button" className="btn btn-secondary" disabled={busy || !acc} onClick={() => run(async () => void (await secApi.generate(acc), await reload()))}>
              {busy ? t("security.settings.creating") : t("security.settings.create")}
            </button>
          )}
          <button type="button" className="btn btn-secondary" disabled={busy} onClick={() => pick(true)}>
            {t(`security.settings.import.${kind}`)}
          </button>
        </div>
      </div>
    );
  };

  return (
    <div className="sec-settings">
      <h2 className="rk-settings-h">{t("security.settings.title")}</h2>
      <p className="rk-settings-intro">{t("security.settings.intro")}</p>

      {accounts.length > 1 && (
        <select className="input sec-acc" value={acc} onChange={(e) => setAcc(e.target.value)} aria-label={t("security.settings.account")}>
          {accounts.map((a) => (
            <option key={a.id} value={a.id}>
              {a.email}
            </option>
          ))}
        </select>
      )}

      {msg && (
        <div className={msg.tone === "err" ? "mk-banner mk-banner-danger" : "mk-banner"} role={msg.tone === "err" ? "alert" : "status"}>
          <i className={`ph ${msg.tone === "err" ? "ph-warning-octagon" : "ph-check-circle"}`} />
          <span>{msg.text}</span>
        </div>
      )}
      {pending && (
        <form
          className="sec-password"
          onSubmit={(e) => {
            e.preventDefault();
            void run(() => importFile(pending.path, pending.password));
          }}
        >
          <i className="ph ph-password" />
          <span>{t("security.settings.passwordFor", { file: pending.path.split(/[\\/]/).pop() })}</span>
          <input className="input" type="password" autoFocus autoComplete="off" value={pending.password} onChange={(e) => setPending({ ...pending, password: e.target.value })} aria-label={t("security.settings.password")} />
          <button type="submit" className="btn btn-primary" disabled={busy}>
            {t("security.settings.unlock")}
          </button>
          <button type="button" className="btn btn-ghost" onClick={() => setPending(null)}>
            {t("common.cancel")}
          </button>
        </form>
      )}
      {confirm && (
        <div className="mk-banner mk-banner-danger" role="alert">
          <i className="ph ph-warning" />
          <span>{t(confirm.own ? "security.settings.confirmOwn" : "security.settings.confirmOther", { name: confirm.name || confirm.email })}</span>
          <button
            type="button"
            className="btn btn-danger"
            onClick={() =>
              run(async () => {
                await secApi.remove(confirm.kind, confirm.fingerprint);
                setConfirm(null);
                await reload();
              })
            }
          >
            {t("security.settings.delete")}
          </button>
          <button type="button" className="btn btn-ghost" onClick={() => setConfirm(null)}>
            {t("common.cancel")}
          </button>
        </div>
      )}

      <div className="sec-grid">
        {ownBlock("smime")}
        {ownBlock("pgp")}
      </div>

      {st && (
        <div className="sec-defaults">
          <div className="tl-block-title">{t("security.settings.defaults")}</div>
          <label className="ck-check">
            <input type="checkbox" checked={st.signDefault} onChange={(e) => void update({ signDefault: e.target.checked })} />
            {t("security.settings.signDefault")}
          </label>
          <label className="ck-check">
            <input type="checkbox" checked={st.encryptAuto} onChange={(e) => void update({ encryptAuto: e.target.checked })} />
            {t("security.settings.encryptAuto")}
          </label>
          <label className="ck-check">
            <input type="checkbox" checked={st.encryptDefault} onChange={(e) => void update({ encryptDefault: e.target.checked })} />
            {t("security.settings.encryptDefault")}
          </label>
          <div className="sec-prefer">
            <span>{t("security.settings.prefer")}</span>
            {(["smime", "pgp"] as const).map((k) => (
              <label key={k} className="ck-check">
                <input type="radio" name="prefer" checked={st.prefer === k} onChange={() => void update({ prefer: k })} />
                {t(`security.kind.${k}`)}
              </label>
            ))}
          </div>
          <label className="ck-check">
            <input type="checkbox" checked={st.autocrypt} onChange={(e) => void update({ autocrypt: e.target.checked })} />
            {t("security.settings.autocrypt")}
          </label>
          <RevocationToggle />
        </div>
      )}

      <div className="sec-others">
        <div className="sec-others-head">
          <div className="tl-block-title">{t("security.servers.title")}</div>
          <button type="button" className="btn btn-secondary" disabled={busy} onClick={addServerCert}>
            {t("security.servers.import")}
          </button>
        </div>
        <p className="sec-note">{t("security.servers.hint")}</p>
        {serverCerts.length > 0 && (
          <div className="sec-table" role="table">
            {serverCerts.map((c) => (
              <div key={c.fingerprint} className="sec-row" role="row">
                <span className="tag">{t(c.isCa ? "security.servers.ca" : "security.servers.server")}</span>
                <span className="sec-row-main">
                  <span>{c.subject}</span>
                  <span className="sec-fp" title={shortFingerprint(c.fingerprint, true)}>
                    {shortFingerprint(c.fingerprint)} · {t("security.settings.expires", { date: date(c.notAfter) })}
                  </span>
                </span>
                <button
                  type="button"
                  className="mk-icon"
                  aria-label={t("security.settings.delete")}
                  onClick={() => run(async () => void (await secApi.removeServerCert(c.fingerprint), setServerCerts(await secApi.serverCerts())))}
                >
                  <i className="ph ph-trash" />
                </button>
              </div>
            ))}
          </div>
        )}
      </div>

      <div className="sec-others">
        <div className="sec-others-head">
          <div className="tl-block-title">{t("security.settings.others")}</div>
          <input className="input" placeholder={t("security.settings.search")} value={filter} onChange={(e) => setFilter(e.target.value)} aria-label={t("security.settings.search")} />
          <button type="button" className="btn btn-secondary" disabled={busy} onClick={() => pick(false)}>
            {t("security.settings.importOther")}
          </button>
        </div>
        <p className="sec-note">{t("security.settings.othersHint")}</p>
        {others.length === 0 ? (
          <div className="sec-own-empty">{t("security.settings.noOthers")}</div>
        ) : (
          <div className="sec-table" role="table">
            {others.map((k) => (
              <div key={`${k.kind}${k.fingerprint}${k.email}`} className="sec-row" role="row">
                <span className={`tag ${k.kind === "smime" ? "tag-accent" : ""}`}>{t(`security.kind.${k.kind}`)}</span>
                <span className="sec-row-main">
                  <span>{k.email || k.name}</span>
                  <span className="sec-fp" title={shortFingerprint(k.fingerprint, true)}>
                    {shortFingerprint(k.fingerprint)} · {t(`security.source.${k.source}`)}
                    {k.expires ? ` · ${t("security.settings.expires", { date: date(k.expires) })}` : ""}
                  </span>
                </span>
                <button
                  type="button"
                  className={k.trusted ? "sec-trust sec-trust-on" : "sec-trust"}
                  aria-pressed={k.trusted}
                  title={t("security.settings.verifyHint")}
                  onClick={() => run(async () => void (await secApi.trust(k.kind, k.fingerprint, !k.trusted), await reload()))}
                >
                  <i className={`ph ${k.trusted ? "ph-seal-check" : "ph-seal-question"}`} />
                  {t(k.trusted ? "security.settings.verified" : "security.settings.notVerified")}
                </button>
                <button type="button" className="mk-icon" aria-label={t("security.settings.export")} onClick={() => exportKey(k)}>
                  <i className="ph ph-export" />
                </button>
                <button type="button" className="mk-icon" aria-label={t("security.settings.delete")} onClick={() => setConfirm(k)}>
                  <i className="ph ph-trash" />
                </button>
              </div>
            ))}
          </div>
        )}
      </div>
    </div>
  );
}

/** "Check whether certificates were revoked": asks the certificate's own CA (OCSP / CRL). */
function RevocationToggle() {
  const { t } = useTranslation();
  const [on, setOn] = useState<boolean | null>(null);
  useEffect(() => void secApi.revocationEnabled().then(setOn), []);
  if (on === null) return null;
  return (
    <label className="ck-check" title={t("security.settings.revocationHint")}>
      <input
        type="checkbox"
        checked={on}
        onChange={(e) => {
          setOn(e.target.checked);
          void secApi.setRevocationEnabled(e.target.checked);
        }}
      />
      {t("security.settings.revocation")}
    </label>
  );
}
