import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { invoke } from "@tauri-apps/api/core";
import { live } from "../mail/api";

export interface AssistantConfig {
  provider: "" | "local" | "claude";
  endpoint: string;
  model: string;
  hasKey: boolean;
}

export type AssistantMode = "rewrite" | "shorter" | "formal" | "translate";

const demo: AssistantConfig = { provider: "", endpoint: "", model: "", hasKey: false };

export const assistant = {
  get: () => (live ? invoke<AssistantConfig>("assistant_get") : Promise.resolve(demo)),
  set: (settings: AssistantConfig, apiKey: string | null) => invoke<void>("assistant_set", { settings, apiKey }),
  run: (mode: AssistantMode, text: string, lang: string) => invoke<string>("assistant_run", { mode, text, lang }),
};

/** Settings › Writing assistant: off, a model server you run (Ollama, LM Studio, the Clear server), or Claude. */
export function AssistantSettings() {
  const { t } = useTranslation();
  const [cfg, setCfg] = useState<AssistantConfig>(demo);
  const [key, setKey] = useState("");
  const [msg, setMsg] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => void assistant.get().then(setCfg), []);

  const save = async (removeKey = false) => {
    setBusy(true);
    setMsg(null);
    try {
      await assistant.set(cfg, removeKey ? "" : key.trim() ? key.trim() : null);
      setKey("");
      setCfg(await assistant.get());
      setMsg(t("assistant.saved"));
    } catch (e) {
      setMsg(String(e));
    } finally {
      setBusy(false);
    }
  };

  const test = async () => {
    setBusy(true);
    setMsg(null);
    try {
      await save();
      const out = await assistant.run("formal", "hi, can we meet tmrw at 10? thx", "English");
      setMsg(t("assistant.testOk", { text: out.slice(0, 160) }));
    } catch (e) {
      setMsg(String(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="tl-assistant">
      <h2 className="rk-settings-h">{t("assistant.title")}</h2>
      <p className="rk-settings-intro">{t("assistant.intro")}</p>
      <div className="seg" role="radiogroup" aria-label={t("assistant.provider")}>
        {(["", "local", "claude"] as const).map((p) => (
          <label key={p || "off"} className="seg-opt">
            <input type="radio" name="as-provider" checked={cfg.provider === p} onChange={() => setCfg({ ...cfg, provider: p })} />
            {t(`assistant.providers.${p || "off"}`)}
          </label>
        ))}
      </div>
      {cfg.provider && <p className="mk-help">{t(`assistant.help.${cfg.provider}`)}</p>}
      {cfg.provider === "local" && (
        <div className="mk-setup-grid2">
          <div className="field">
            <label htmlFor="as-endpoint">{t("assistant.endpoint")}</label>
            <input id="as-endpoint" className="input" placeholder="http://localhost:11434/v1" value={cfg.endpoint} onChange={(e) => setCfg({ ...cfg, endpoint: e.target.value })} />
          </div>
          <div className="field">
            <label htmlFor="as-model">{t("assistant.model")}</label>
            <input id="as-model" className="input" placeholder="llama3.1" value={cfg.model} onChange={(e) => setCfg({ ...cfg, model: e.target.value })} />
          </div>
        </div>
      )}
      {cfg.provider === "claude" && (
        <div className="field">
          <label htmlFor="as-model">{t("assistant.model")}</label>
          <input id="as-model" className="input" placeholder="claude-opus-5-5" value={cfg.model} onChange={(e) => setCfg({ ...cfg, model: e.target.value })} />
        </div>
      )}
      {cfg.provider && (
        <div className="field">
          <label htmlFor="as-key">{cfg.provider === "claude" ? t("assistant.apiKey") : t("assistant.apiKeyOptional")}</label>
          <input
            id="as-key"
            className="input"
            type="password"
            autoComplete="off"
            placeholder={cfg.hasKey ? t("assistant.keySaved") : ""}
            value={key}
            onChange={(e) => setKey(e.target.value)}
          />
          {cfg.hasKey && (
            <button type="button" className="mk-link" onClick={() => void save(true)}>
              {t("assistant.removeKey")}
            </button>
          )}
        </div>
      )}
      <div className="mk-setup-actions">
        {cfg.provider && (
          <button type="button" className="btn btn-secondary" disabled={busy || !live} onClick={() => void test()}>
            {t("assistant.test")}
          </button>
        )}
        <button type="button" className="btn btn-primary" disabled={busy || !live} onClick={() => void save()}>
          {t("common.save")}
        </button>
      </div>
      {msg && <p className="mk-help">{msg}</p>}
    </div>
  );
}
