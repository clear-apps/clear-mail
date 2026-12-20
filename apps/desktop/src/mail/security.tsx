import { useEffect, useState, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { invoke } from "@tauri-apps/api/core";
import { live, type SecurityInfo } from "./api";

export type CryptoKind = "smime" | "pgp";
export interface KeyRecord {
  kind: CryptoKind;
  fingerprint: string;
  email: string;
  name: string;
  created: number | null;
  expires: number | null;
  source: "own" | "imported" | "autocrypt" | "signed-mail" | "wkd";
  trusted: boolean;
  own: boolean;
}
export interface AccountCrypto {
  pgp: string | null;
  smime: string | null;
  signDefault: boolean;
  encryptDefault: boolean;
  prefer: CryptoKind;
  autocrypt: boolean;
  encryptAuto: boolean;
}
export interface ServerCert { fingerprint: string; subject: string; issuer: string; notAfter: number; isCa: boolean }
let demoServerCerts: ServerCert[] = [];
export interface RecipientKeys { email: string; pgp: boolean; smime: boolean; smimeUnverified: boolean }

// ── demo data (browser preview) ──
let demoKeys: KeyRecord[] = [
  { kind: "smime", fingerprint: "5A1F0C77E2B94D1A8C3E6F20B7D49A1E0C5F3B82D6E7A9C1B2F4E8D0A3C6B9E1", email: "andrei.popescu@example.com", name: "Andrei Popescu", created: 1767225600, expires: 1830297600, source: "own", trusted: true, own: true },
  { kind: "smime", fingerprint: "3CD6D9FB94A3737FF05CB2C0C41C67AB6731580C45FDC4EB52E65CC0027F304E", email: "ioana.marin@example.com", name: "Ioana Marin", created: 1767225600, expires: 1830297600, source: "signed-mail", trusted: true, own: false },
  { kind: "pgp", fingerprint: "FC0855C267FFF6EB88589F840D8353192EFE6019", email: "radu@studio.ro", name: "Radu Ene <radu@studio.ro>", created: 1767225600, expires: null, source: "autocrypt", trusted: false, own: false },
];
let demoSettings: AccountCrypto = { pgp: null, smime: demoKeys[0].fingerprint, signDefault: true, encryptDefault: false, prefer: "smime", autocrypt: true, encryptAuto: true };

const call = <T,>(cmd: string, args: Record<string, unknown>, demo: () => T): Promise<T> => (live ? invoke<T>(cmd, args) : Promise.resolve(demo()));

export const secApi = {
  serverCerts: () => call<ServerCert[]>("sec_server_certs", {}, () => demoServerCerts),
  addServerCert: (path: string) =>
    call<ServerCert[]>("sec_add_server_cert", { path }, () => {
      const c: ServerCert = { fingerprint: "7A1C0E55D2B94F1A8C3E6F20B7D49A1E0C5F3B82D6E7A9C1B2F4E8D0A3C6B9F2", subject: "Firma SRL Root CA", issuer: "Firma SRL Root CA", notAfter: 1893456000, isCa: true };
      demoServerCerts = [...demoServerCerts, c];
      return [c];
    }),
  removeServerCert: (fingerprint: string) =>
    call<void>("sec_remove_server_cert", { fingerprint }, () => void (demoServerCerts = demoServerCerts.filter((c) => c.fingerprint !== fingerprint))),
  keys: () => call<KeyRecord[]>("sec_keys", {}, () => demoKeys),
  generate: (accountId: string) =>
    call<KeyRecord>("sec_generate", { accountId }, () => {
      const k: KeyRecord = { kind: "pgp", fingerprint: "9E2B4C1D7A8F3E6B0C5D2A9F8E7B6C5D4A3B2C1D", email: "andrei.popescu@example.com", name: "Andrei Popescu <andrei.popescu@example.com>", created: Date.now() / 1000, expires: null, source: "own", trusted: true, own: true };
      demoKeys = [k, ...demoKeys];
      demoSettings = { ...demoSettings, pgp: k.fingerprint };
      return k;
    }),
  import: (path: string, password?: string) => call<KeyRecord[]>("sec_import", { path, password: password ?? null }, () => []),
  exportName: (kind: CryptoKind, fingerprint: string) => call<string>("sec_export_name", { kind, fingerprint }, () => "key.asc"),
  export: (kind: CryptoKind, fingerprint: string, dest: string) => call<void>("sec_export", { kind, fingerprint, dest }, () => undefined),
  remove: (kind: CryptoKind, fingerprint: string) =>
    call<void>("sec_delete", { kind, fingerprint }, () => void (demoKeys = demoKeys.filter((k) => k.fingerprint !== fingerprint))),
  trust: (kind: CryptoKind, fingerprint: string, trusted: boolean) =>
    call<void>("sec_trust", { kind, fingerprint, trusted }, () => void (demoKeys = demoKeys.map((k) => (k.fingerprint === fingerprint ? { ...k, trusted } : k)))),
  revocation: (id: number) => call<SecurityInfo | null>("sec_revocation", { id }, () => null),
  revocationEnabled: () => call<boolean>("sec_revocation_enabled", {}, () => true),
  setRevocationEnabled: (on: boolean) => call<void>("sec_set_revocation_enabled", { on }, () => undefined),
  settings: (accountId: string) => call<AccountCrypto>("sec_settings", { accountId }, () => demoSettings),
  saveSettings: (accountId: string, settings: AccountCrypto) => call<void>("sec_save_settings", { accountId, settings }, () => void (demoSettings = settings)),
  recipients: (emails: string[], lookup: boolean) =>
    call<RecipientKeys[]>("sec_recipients", { emails, lookup }, () =>
      emails.map((e) => ({
        email: e,
        smime: demoKeys.some((k) => k.kind === "smime" && k.email === e && k.trusted),
        smimeUnverified: demoKeys.some((k) => k.kind === "smime" && k.email === e && !k.trusted),
        pgp: demoKeys.some((k) => k.kind === "pgp" && k.email === e),
      })),
    ),
};

/** "3CD6 D9FB … 304E": groups of four, the way people compare fingerprints out loud. */
export function shortFingerprint(fp: string, full = false): string {
  const groups = fp.match(/.{1,4}/g) ?? [];
  return full ? groups.join(" ") : groups.length > 6 ? `${groups.slice(0, 3).join(" ")} … ${groups.slice(-2).join(" ")}` : groups.join(" ");
}

/** Reading pane: what Clear knows about the signature / encryption of this message. */
export function SecurityBanner({ info, onChanged }: { info: SecurityInfo; onChanged: () => void }) {
  const { t } = useTranslation();
  const [details, setDetails] = useState(false);
  const kind = t(`security.kind.${info.method}`);
  const who = info.signer ? (info.signerEmail && !info.signer.includes(info.signerEmail) ? `${info.signer} <${info.signerEmail}>` : info.signer) : (info.signerEmail ?? "");

  const lines: { tone: "ok" | "warn" | "danger" | "info"; icon: string; text: string; action?: ReactNode }[] = [];
  if (info.encrypted) {
    lines.push(
      info.decrypted
        ? { tone: "ok", icon: "ph-lock-key", text: t("security.read.encrypted", { kind }) }
        : { tone: "danger", icon: "ph-lock-key", text: t("security.read.cantOpen", { kind }) },
    );
  }
  if (info.signature === "valid" && info.revocation === "revoked") {
    lines.push({ tone: "danger", icon: "ph-seal-warning", text: t("security.read.revoked", { who, detail: info.revocationDetail ?? "" }) });
  } else if (info.signature === "valid") {
    if (!info.signerMatchesFrom) lines.push({ tone: "warn", icon: "ph-seal-warning", text: t("security.read.otherSigner", { who }) });
    else if (info.trusted) lines.push({ tone: "ok", icon: "ph-seal-check", text: t("security.read.verified", { who }) });
    else
      lines.push({
        tone: "info",
        icon: "ph-seal-question",
        text: t(`security.read.unverified.${info.method}`, { who }),
        action: info.fingerprint ? (
          <button
            type="button"
            className="btn btn-ghost"
            onClick={async () => {
              await secApi.trust(info.method, info.fingerprint!, true);
              onChanged();
            }}
          >
            {t("security.read.markVerified")}
          </button>
        ) : undefined,
      });
  } else if (info.signature === "invalid") {
    lines.push({ tone: "danger", icon: "ph-seal-warning", text: t("security.read.broken") });
  } else if (info.signature === "unknown") {
    lines.push({ tone: "info", icon: "ph-seal-question", text: t("security.read.unknownKey") });
  }
  if (!lines.length) return null;
  return (
    <div className="sec-banner-group">
      {lines.map((l, i) => (
        <div key={i} className={`mk-banner sec-banner sec-${l.tone}`} role={l.tone === "danger" ? "alert" : undefined}>
          <i className={`ph ${l.icon}`} />
          <span>{l.text}</span>
          {l.action}
          {i === 0 && (info.fingerprint || info.error) && (
            <button type="button" className="btn btn-ghost" aria-expanded={details} onClick={() => setDetails((v) => !v)}>
              {t("security.read.details")}
            </button>
          )}
        </div>
      ))}
      {details && (
        <dl className="sec-details">
          {info.signer && (
            <>
              <dt>{t("security.read.signer")}</dt>
              <dd>{who}</dd>
            </>
          )}
          {info.fingerprint && (
            <>
              <dt>{t("security.fingerprint")}</dt>
              <dd className="sec-fp">{shortFingerprint(info.fingerprint, true)}</dd>
            </>
          )}
          {info.signedAt && (
            <>
              <dt>{t("security.read.signedAt")}</dt>
              <dd>{new Date(info.signedAt * 1000).toLocaleString("en-GB")}</dd>
            </>
          )}
          {info.error && (
            <>
              <dt>{t("security.read.error")}</dt>
              <dd>{info.error}</dd>
            </>
          )}
        </dl>
      )}
    </div>
  );
}

export interface ComposeSecurity {
  sign: boolean;
  encrypt: boolean;
  method: CryptoKind;
  /** Own key/certificate per method, for this account. */
  has: Record<CryptoKind, boolean>;
  /** Recipients we can't encrypt to with `method`. */
  missing: string[];
  /** S/MIME: recipients whose certificate exists but isn't verified yet. */
  unverified: string[];
  checking: boolean;
  /** Encryption the app turned on by itself because every recipient has a key. */
  auto: boolean;
  setSign: (v: boolean) => void;
  setEncrypt: (v: boolean) => void;
  setMethod: (m: CryptoKind) => void;
  /** Value for Outgoing.security, or null when nothing is asked. */
  outgoing: { sign: boolean; encrypt: boolean; method: CryptoKind } | null;
}

/** Compose: per-account defaults, recipient key check (with Web Key Directory lookup for OpenPGP). */
export function useComposeSecurity(accountId: string, recipients: string[]): ComposeSecurity {
  const [st, setSt] = useState<AccountCrypto | null>(null);
  const [sign, setSign] = useState(false);
  const [encrypt, setEncrypt] = useState(false);
  const [method, setMethod] = useState<CryptoKind>("smime");
  const [keys, setKeys] = useState<RecipientKeys[]>([]);
  const [checking, setChecking] = useState(false);
  // Encryption the app turned on by itself (every recipient has a key); a click on the lock wins.
  const [auto, setAuto] = useState(false);
  const [userChose, setUserChose] = useState(false);

  useEffect(() => {
    let alive = true;
    void secApi.settings(accountId).then((s) => {
      if (!alive) return;
      setSt(s);
      const has = { smime: !!s.smime, pgp: !!s.pgp };
      const m: CryptoKind = has[s.prefer] ? s.prefer : has.smime ? "smime" : has.pgp ? "pgp" : s.prefer;
      setMethod(m);
      setSign(s.signDefault && has[m]);
      setEncrypt(s.encryptDefault);
    });
    return () => {
      alive = false;
    };
  }, [accountId]);

  const key = recipients.map((r) => r.toLowerCase()).sort().join(",");
  // Automatic mode: look only at keys already on this device (no network lookups while typing).
  useEffect(() => {
    if (!st?.encryptAuto || st.encryptDefault || userChose) return;
    if (!recipients.length) {
      setAuto(false);
      setEncrypt(false);
      return;
    }
    let alive = true;
    const h = window.setTimeout(() => {
      void secApi.recipients(recipients, false).then((ks) => {
        if (!alive) return;
        const own = { smime: !!st.smime, pgp: !!st.pgp };
        const order: CryptoKind[] = st.prefer === "pgp" ? ["pgp", "smime"] : ["smime", "pgp"];
        const m = order.find((k) => own[k] && ks.length > 0 && ks.every((r) => r[k]));
        setAuto(!!m);
        setEncrypt(!!m);
        if (m) setMethod(m);
      });
    }, 400);
    return () => {
      alive = false;
      window.clearTimeout(h);
    };
  }, [key, st, userChose]); // eslint-disable-line react-hooks/exhaustive-deps

  useEffect(() => {
    if (!encrypt || !recipients.length) return setKeys([]);
    setChecking(true);
    const h = window.setTimeout(() => {
      void secApi
        .recipients(recipients, method === "pgp")
        .then(setKeys)
        .finally(() => setChecking(false));
    }, 400);
    return () => window.clearTimeout(h);
  }, [key, encrypt, method]); // eslint-disable-line react-hooks/exhaustive-deps

  const has = { smime: !!st?.smime, pgp: !!st?.pgp };
  const unverified = encrypt && method === "smime" ? keys.filter((k) => !k.smime && k.smimeUnverified).map((k) => k.email) : [];
  const missing = encrypt ? keys.filter((k) => !k[method] && !unverified.includes(k.email)).map((k) => k.email) : [];
  return {
    sign,
    encrypt,
    method,
    has,
    missing,
    unverified,
    checking,
    auto: auto && encrypt,
    setSign,
    setEncrypt: (v: boolean) => {
      setUserChose(true);
      setAuto(false);
      setEncrypt(v);
    },
    setMethod,
    outgoing: sign || encrypt ? { sign, encrypt, method } : null,
  };
}
