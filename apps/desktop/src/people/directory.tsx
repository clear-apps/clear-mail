// Company directory (LDAP) settings + API, and recipient suggestions for Compose (REQUIREMENTS M12).
import { invoke } from "@tauri-apps/api/core";
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { live, type Address } from "../mail/api";
import type { ContactCard } from "./api";

export interface DirectoryConfig { enabled: boolean; name: string; url: string; starttls: boolean; baseDn: string; bindDn: string; filter: string }
export interface Suggestion { name: string; email: string; kind: "recent" | "contact" | "list" | "directory"; members: Address[]; count: number }

const blank = (): ContactCard => ({
  uid: "", displayName: "", firstName: "", lastName: "", emails: [], phones: [], company: "", department: "", title: "", address: "", birthday: "", notes: "", website: "", groups: [], members: [], isGroup: false,
});

let demoCfg: DirectoryConfig = { enabled: true, name: "Company directory", url: "ldaps://ldap.example.com", starttls: false, baseDn: "dc=firma,dc=ro", bindDn: "", filter: "" };
const demoPeople: ContactCard[] = [
  { ...blank(), uid: "ldap:1", displayName: "Elena Dobre", firstName: "Elena", lastName: "Dobre", emails: [{ kind: "work", value: "elena.dobre@example.com" }], title: "HR manager", department: "People", phones: [{ kind: "work", value: "+40 21 000 0102" }] },
  { ...blank(), uid: "ldap:2", displayName: "Mihai Constantin", firstName: "Mihai", lastName: "Constantin", emails: [{ kind: "work", value: "mihai.constantin@example.com" }], title: "IT lead", department: "IT" },
  { ...blank(), uid: "ldap:3", displayName: "Cristina Barbu", firstName: "Cristina", lastName: "Barbu", emails: [{ kind: "work", value: "cristina.barbu@example.com" }], title: "Accountant", department: "Finance" },
];

function call<T>(cmd: string, args: Record<string, unknown>, fallback: () => T): Promise<T> {
  return live ? invoke<T>(cmd, args) : Promise.resolve(fallback());
}

export const directory = {
  get: () => call<DirectoryConfig>("dir_get", {}, () => demoCfg),
  set: (config: DirectoryConfig, password: string | null) => call<void>("dir_set", { config, password }, () => void (demoCfg = config)),
  test: (config: DirectoryConfig, password: string | null) => call<number>("dir_test", { config, password }, () => demoPeople.length),
  search: (query: string) =>
    call<ContactCard[]>("dir_search", { query }, () => (query.trim().length < 2 ? [] : demoPeople.filter((p) => `${p.displayName} ${p.emails[0]?.value}`.toLowerCase().includes(query.toLowerCase())))),
  suggest: (prefix: string) =>
    call<Suggestion[]>("mail_suggest", { prefix }, () => {
      const q = prefix.toLowerCase();
      const out: Suggestion[] = [];
      if ("sales team".includes(q) || "echipa".includes(q))
        out.push({ name: "Sales team", email: "", kind: "list", members: [{ name: "", email: "ana.stoica@example.com" }, { name: "", email: "radu.popa@example.com" }], count: 0 });
      for (const p of demoPeople) if (`${p.displayName} ${p.emails[0].value}`.toLowerCase().includes(q)) out.push({ name: p.displayName, email: p.emails[0].value, kind: "directory", members: [], count: 0 });
      return out;
    }),
};

export const SUGGESTION_ICON: Record<Suggestion["kind"], string> = { recent: "ph-clock-counter-clockwise", contact: "ph-address-book", list: "ph-users-three", directory: "ph-buildings" };

/** Settings › Directory: the company LDAP server used by Contacts and recipient suggestions. */
export function DirectorySettings() {
  const { t } = useTranslation();
  const [cfg, setCfg] = useState<DirectoryConfig | null>(null);
  const [password, setPassword] = useState("");
  const [status, setStatus] = useState<{ ok: boolean; text: string } | null>(null);
  const [busy, setBusy] = useState(false);
  useEffect(() => void directory.get().then(setCfg), []);
  if (!cfg) return null;
  const upd = (p: Partial<DirectoryConfig>) => {
    setCfg({ ...cfg, ...p });
    setStatus(null);
  };
  const pw = password ? password : null;
  return (
    <div className="dir-settings">
      <h2 className="rk-settings-h">{t("directory.title")}</h2>
      <p className="rk-settings-intro">{t("directory.intro")}</p>
      <label className="ck-check">
        <input type="checkbox" checked={cfg.enabled} onChange={(e) => upd({ enabled: e.target.checked })} />
        {t("directory.enabled")}
      </label>
      <div className="mk-setup-grid2">
        <div className="field">
          <label htmlFor="dir-name">{t("directory.name")}</label>
          <input id="dir-name" className="input" placeholder={t("directory.namePh")} value={cfg.name} onChange={(e) => upd({ name: e.target.value })} />
        </div>
        <div className="field">
          <label htmlFor="dir-url">{t("directory.url")}</label>
          <input id="dir-url" className="input" placeholder="ldaps://ldap.example.com" value={cfg.url} onChange={(e) => upd({ url: e.target.value.trim() })} />
        </div>
        <div className="field">
          <label htmlFor="dir-base">{t("directory.base")}</label>
          <input id="dir-base" className="input" placeholder="dc=firma,dc=ro" value={cfg.baseDn} onChange={(e) => upd({ baseDn: e.target.value })} />
        </div>
        <div className="field">
          <label htmlFor="dir-bind">{t("directory.bind")}</label>
          <input id="dir-bind" className="input" placeholder={t("directory.bindPh")} value={cfg.bindDn} onChange={(e) => upd({ bindDn: e.target.value })} />
        </div>
        <div className="field">
          <label htmlFor="dir-pw">{t("directory.password")}</label>
          <input id="dir-pw" className="input" type="password" autoComplete="off" placeholder={t("directory.passwordPh")} value={password} onChange={(e) => setPassword(e.target.value)} />
        </div>
        <div className="field">
          <label htmlFor="dir-filter">{t("directory.filter")}</label>
          <input id="dir-filter" className="input" placeholder={t("directory.filterPh")} value={cfg.filter} onChange={(e) => upd({ filter: e.target.value })} />
        </div>
      </div>
      <label className="ck-check">
        <input type="checkbox" checked={cfg.starttls} disabled={!cfg.url.startsWith("ldap://")} onChange={(e) => upd({ starttls: e.target.checked })} />
        {t("directory.starttls")}
      </label>
      {cfg.url.startsWith("ldap://") && !cfg.starttls && <p className="sec-note">{t("directory.plainWarn")}</p>}
      {status && <div className={status.ok ? "dir-ok" : "mk-c-error"}>{status.text}</div>}
      <div className="dialog-actions">
        <button
          type="button"
          className="btn btn-secondary"
          disabled={busy || !cfg.url || !cfg.baseDn}
          onClick={async () => {
            setBusy(true);
            try {
              setStatus({ ok: true, text: t("directory.testOk", { count: await directory.test(cfg, pw) }) });
            } catch (e) {
              setStatus({ ok: false, text: String(e) });
            } finally {
              setBusy(false);
            }
          }}
        >
          {t("directory.test")}
        </button>
        <button
          type="button"
          className="btn btn-primary"
          disabled={busy}
          onClick={async () => {
            try {
              await directory.set(cfg, pw);
              setPassword("");
              setStatus({ ok: true, text: t("directory.saved") });
            } catch (e) {
              setStatus({ ok: false, text: String(e) });
            }
          }}
        >
          {t("common.save")}
        </button>
      </div>
    </div>
  );
}
