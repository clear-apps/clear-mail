import { useState } from "react";
import { DirectorySettings } from "../people/directory";
import { useTranslation } from "react-i18next";
import { ThemePicker, type ThemeId } from "@clear/ui";
import { AccountsSettings, SignatureSettings } from "../mail/MailSettings";
import { RulesSettings } from "../tools/RulesSettings";
import { OooSettings } from "../tools/OooSettings";
import { DataSettings } from "../tools/DataSettings";
import { DelegationSettings } from "../tools/DelegationSettings";
import { UpdatesSettings } from "../tools/UpdatesSettings";
import { CategoriesSettings } from "../mail/categories";
import { SecuritySettings } from "../tools/SecuritySettings";
import { JunkBox } from "../tools/Junk";
import { AssistantSettings } from "../tools/AssistantSettings";

export type Section = "accounts" | "ooo" | "signatures" | "rules" | "delegates" | "security" | "directory" | "data" | "assistant" | "appearance" | "about";

const SECTIONS: { id: Section; icon: string }[] = [
  { id: "accounts", icon: "ph-at" },
  { id: "ooo", icon: "ph-airplane-tilt" },
  { id: "signatures", icon: "ph-signature" },
  { id: "rules", icon: "ph-funnel" },
  { id: "delegates", icon: "ph-users" },
  { id: "security", icon: "ph-shield-check" },
  { id: "directory", icon: "ph-buildings" },
  { id: "data", icon: "ph-cloud-arrow-down" },
  { id: "assistant", icon: "ph-sparkle" },
  { id: "appearance", icon: "ph-palette" },
  { id: "about", icon: "ph-info" },
];

/** Settings (Mail 3b / 4a / 5d / 5i layout: 200px section nav + content). */
export function Settings({ theme, onTheme, initial = "accounts" }: { theme: ThemeId; onTheme: (id: ThemeId) => void; initial?: Section }) {
  const { t } = useTranslation();
  const [section, setSection] = useState<Section>(initial);
  const flush = section !== "signatures" && section !== "appearance" && section !== "delegates" && section !== "about" && section !== "security" && section !== "assistant" && section !== "directory";

  return (
    <div className="rk-settings">
      <nav className="rk-settings-nav" aria-label={t("settings.title")}>
        <div className="rk-settings-title">{t("settings.title")}</div>
        {SECTIONS.map((s) => (
          <button key={s.id} type="button" className="rk-settings-nav-item" aria-current={s.id === section ? "page" : undefined} onClick={() => setSection(s.id)}>
            <i className={`ph ${s.icon}`} />
            {t(`settings.sections.${s.id}`)}
          </button>
        ))}
      </nav>
      <section className={flush ? "rk-settings-content rk-settings-flush" : "rk-settings-content"}>
        {section === "accounts" && <AccountsSettings />}
        {section === "ooo" && <OooSettings />}
        {section === "signatures" && <SignatureSettings />}
        {section === "rules" && <RulesSettings />}
        {section === "data" && <DataSettings />}
        {section === "delegates" && <DelegationSettings />}
        {section === "about" && <UpdatesSettings />}
        {section === "security" && (
          <>
            <SecuritySettings />
            <JunkBox />
          </>
        )}
        {section === "directory" && <DirectorySettings />}
        {section === "assistant" && <AssistantSettings />}
        {section === "appearance" && (
          <>
            <h2 className="rk-settings-h">{t("settings.theme.title")}</h2>
            <p className="rk-settings-intro">{t("settings.theme.intro")}</p>
            <ThemePicker value={theme} onChange={onTheme} modeLabel={(m) => t(`settings.theme.mode.${m}`)} />
            <CategoriesSettings />
          </>
        )}
      </section>
    </div>
  );
}
