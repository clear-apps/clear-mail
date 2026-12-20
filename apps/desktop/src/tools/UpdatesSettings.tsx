import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { open } from "@tauri-apps/plugin-dialog";
import { Logo } from "@clear/ui";
import { live } from "../mail/api";
import { fileSize } from "../mail/format";

export interface VersionInfo { short: string; full: string; endpoint: string; auto: boolean; lastCheck: number | null; managed?: boolean }
export interface UpdateInfo { version: string; short: string; notes: string; date: string | null }

const demoVersion: VersionInfo = { short: "0.3", full: "0.3.0", endpoint: "https://github.com/clear-apps/clear-mail/releases/latest/download/latest.json", auto: true, lastCheck: null, managed: false };

export const updates = {
  version: () => (live ? invoke<VersionInfo>("app_version_info") : Promise.resolve(demoVersion)),
  check: () => (live ? invoke<UpdateInfo | null>("update_check") : Promise.resolve(null)),
  install: () => invoke<void>("update_install"),
  settings: (endpoint: string, auto: boolean) => invoke<void>("update_settings", { endpoint, auto }),
};

/** Downloads, verifies the signature, installs and restarts — with a progress bar. */
export function useInstall() {
  const [progress, setProgress] = useState<{ downloaded: number; total: number | null } | null>(null);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    if (!live) return;
    let off: (() => void) | undefined;
    void listen<{ downloaded: number; total: number | null }>("update:progress", (e) => setProgress(e.payload)).then((u) => (off = u));
    return () => off?.();
  }, []);
  const install = async () => {
    setError(null);
    setProgress({ downloaded: 0, total: null });
    try {
      await updates.install();
    } catch (e) {
      setError(String(e));
      setProgress(null);
    }
  };
  return { progress, error, install };
}

/** Settings › About & updates. */
export function UpdatesSettings() {
  const { t } = useTranslation();
  const [v, setV] = useState<VersionInfo | null>(null);
  const [found, setFound] = useState<UpdateInfo | null | undefined>(undefined);
  const [checking, setChecking] = useState(false);
  const [endpoint, setEndpoint] = useState("");
  const [msg, setMsg] = useState<string | null>(null);
  const { progress, error, install } = useInstall();

  useEffect(() => {
    void updates.version().then((x) => {
      setV(x);
      setEndpoint(x.endpoint);
    });
  }, []);
  if (!v) return null;

  const check = async () => {
    setChecking(true);
    setMsg(null);
    try {
      setFound(await updates.check());
      setV(await updates.version());
    } catch (e) {
      setMsg(String(e));
    } finally {
      setChecking(false);
    }
  };

  const head = (
    <div className="tl-about-head">
      <Logo size={44} mail />
      <div>
        <div className="tl-about-name">Clear {v.short}</div>
        <div className="mk-muted">
          {t("about.full", { v: v.short })} · Mail · Calendar · Contacts · Tasks
        </div>
      </div>
    </div>
  );

  // Installed by the operating system (e.g. shipped with a Linux distribution): it brings Clear's updates.
  if (v.managed) {
    return (
      <div className="tl-about">
        {head}
        <div className="tl-update-card">
          <div className="tl-update-title">
            <i className="ph ph-check-circle" />
            {t("about.managed")}
          </div>
          <div className="mk-muted">{t("about.managedHelp")}</div>
        </div>
      </div>
    );
  }

  return (
    <div className="tl-about">
      {head}

      <div className="tl-update-card">
        {progress ? (
          <>
            <div className="tl-update-title">{t("about.installing", { v: found?.short ?? "" })}</div>
            <div className="tl-bar">
              <div style={{ width: progress.total ? `${Math.round((progress.downloaded / progress.total) * 100)}%` : undefined }} data-indeterminate={!progress.total} />
            </div>
            <div className="mk-muted">
              {fileSize(progress.downloaded)}
              {progress.total ? ` / ${fileSize(progress.total)}` : ""} · {t("about.restartNote")}
            </div>
          </>
        ) : found ? (
          <>
            <div className="tl-update-title">
              <i className="ph ph-arrow-circle-up" />
              {t("about.available", { v: found.short })}
            </div>
            {found.notes && <div className="tl-notes">{found.notes}</div>}
            <div className="tl-actions">
              <button type="button" className="btn btn-primary" onClick={() => void install()}>
                {t("about.install")}
              </button>
              <span className="mk-muted">{t("about.signed")}</span>
            </div>
          </>
        ) : (
          <>
            <div className="tl-update-title">
              <i className={`ph ${found === null ? "ph-check-circle" : "ph-arrows-clockwise"}`} />
              {found === null ? t("about.upToDate", { v: v.short }) : t("about.notChecked")}
            </div>
            <div className="tl-actions">
              <button type="button" className="btn btn-primary" disabled={checking || !live} onClick={() => void check()}>
                {checking ? t("about.checking") : t("about.check")}
              </button>
              {v.lastCheck && <span className="mk-muted">{t("about.lastCheck", { when: new Date(v.lastCheck * 1000).toLocaleString("en-GB", { day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" }) })}</span>}
            </div>
          </>
        )}
        {(error || msg) && <div className="mk-c-error">{error ?? msg}</div>}
      </div>

      <label className="ck-check">
        <input
          type="checkbox"
          checked={v.auto}
          disabled={!live}
          onChange={async (e) => {
            await updates.settings(endpoint, e.target.checked);
            setV({ ...v, auto: e.target.checked });
          }}
        />
        {t("about.auto")}
      </label>

      <div className="field tl-endpoint">
        <label htmlFor="up-url">{t("about.endpoint")}</label>
        <div className="tl-export">
          <input id="up-url" className="input" value={endpoint} placeholder="https://… or \server
okit-updates" onChange={(e) => setEndpoint(e.target.value)} />
          <button
            type="button"
            className="btn btn-secondary"
            disabled={!live}
            onClick={async () => {
              const dir = await open({ directory: true, multiple: false });
              if (typeof dir === "string") setEndpoint(dir);
            }}
          >
            {t("about.chooseFolder")}
          </button>
          <button
            type="button"
            className="btn btn-secondary"
            disabled={!live || endpoint === v.endpoint}
            onClick={async () => {
              try {
                await updates.settings(endpoint, v.auto);
                setV({ ...v, endpoint });
                setMsg(t("about.saved"));
              } catch (e) {
                setMsg(String(e));
              }
            }}
          >
            {t("settings.accounts.save")}
          </button>
        </div>
        <div className="mk-help">{t("about.endpointHelp")}</div>
      </div>
    </div>
  );
}

/** Banner shown when the daily check finds a new version. */
export function UpdateBanner({ info, onLater }: { info: UpdateInfo; onLater: () => void }) {
  const { t } = useTranslation();
  const { progress, error, install } = useInstall();
  return (
    <div className="tl-update-banner" role="status">
      <i className="ph ph-arrow-circle-up" />
      <span>{progress ? t("about.installing", { v: info.short }) : t("about.available", { v: info.short })}</span>
      {progress ? (
        <span className="mk-muted">{progress.total ? `${Math.round((progress.downloaded / progress.total) * 100)}%` : "…"}</span>
      ) : (
        <>
          <button type="button" className="btn btn-primary" onClick={() => void install()}>
            {t("about.install")}
          </button>
          <button type="button" className="btn btn-ghost" onClick={onLater}>
            {t("about.later")}
          </button>
        </>
      )}
      {error && <span className="mk-c-error">{error}</span>}
    </div>
  );
}
