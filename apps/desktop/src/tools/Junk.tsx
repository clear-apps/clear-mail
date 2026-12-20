import { invoke } from "@tauri-apps/api/core";
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { live } from "../mail/api";

/** Settings › Security: the junk filter that learns from Report junk / Not junk (M16). */
export function JunkBox() {
  const { t } = useTranslation();
  const [on, setOn] = useState(true);
  const [stats, setStats] = useState<[number, number]>([0, 0]);
  useEffect(() => {
    if (!live) return;
    void invoke<[boolean, number, number]>("junk_get").then(([o, s, h]) => {
      setOn(o);
      setStats([s, h]);
    });
  }, []);
  return (
    <div className="tl-junk">
      <div className="rk-settings-h">{t("junk.title")}</div>
      <label className="ck-check">
        <input
          type="checkbox"
          checked={on}
          disabled={!live}
          onChange={(e) => {
            setOn(e.target.checked);
            void invoke("junk_set", { on: e.target.checked });
          }}
        />
        {t("junk.toggle")}
      </label>
      <div className="mk-help">{t("junk.help")}</div>
      <div className="mk-muted">{t("junk.stats", { spam: stats[0], ham: stats[1] })}</div>
    </div>
  );
}
