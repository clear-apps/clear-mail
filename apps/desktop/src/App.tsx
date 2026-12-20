import { useCallback, useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { AppRail, Avatar, SearchTrigger, SyncIndicator, THEMES, TopBar, type SyncState, type ThemeId } from "@clear/ui";
import { APPS, SUITE_TITLE, suiteOf, type AppId } from "./shell/apps";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { shortcutLabel } from "./shell/platform";
import { loadTheme, setTheme } from "./shell/theme";
import { Placeholder } from "./screens/Placeholder";
import { Settings, type Section } from "./screens/Settings";
import { MailApp } from "./mail/MailApp";
import { mail } from "./mail/api";
import { CalendarApp } from "./calendar/CalendarApp";
import { ReminderToast } from "./calendar/InviteCard";
import { onReminder, type Reminder } from "./calendar/api";
import { ContactsApp } from "./people/ContactsApp";
import { TasksApp } from "./people/TasksApp";
import { SearchPalette, type Command } from "./tools/SearchPalette";
import { onIntent, request } from "./shell/intents";
import { listen } from "@tauri-apps/api/event";
import { invoke } from "@tauri-apps/api/core";
import { live } from "./mail/api";
import { UpdateBanner, type UpdateInfo } from "./tools/UpdatesSettings";
import "./tools/tools.css";

export function App() {
  const { t } = useTranslation();
  // "?app=sheets" opens an app directly (design review and screenshots).
  const [active, setActive] = useState<AppId>(() => {
    const q = new URLSearchParams(window.location.search).get("app");
    return (APPS.find((a) => a.id === q)?.id ?? "mail") as AppId;
  });
  const [settings, setSettings] = useState<Section | null>(null);
  const [theme, setThemeState] = useState<ThemeId>(loadTheme);
  const [sync, setSync] = useState<SyncState>("synced");
  const [search, setSearch] = useState("");
  const [palette, setPalette] = useState(false);
  const [reminders, setReminders] = useState<Reminder[]>([]);
  const [update, setUpdate] = useState<UpdateInfo | null>(null);

  // Native menu (Help › Check for updates…, About, File › Settings) and the daily update check.
  useEffect(() => {
    if (!live) return;
    const offs: (() => void)[] = [];
    void listen<string>("menu", (e) =>
      setSettings(e.payload === "settings" ? "accounts" : ["import", "export", "archives"].includes(e.payload) ? "data" : "about"),
    ).then((u) => offs.push(u));
    void listen<UpdateInfo>("update:available", (e) => setUpdate(e.payload)).then((u) => offs.push(u));
    return () => offs.forEach((o) => o());
  }, []);
  // Buttons elsewhere in the app open a settings page ("clear-settings" event with the section id).
  useEffect(() => {
    const on = (e: Event) => setSettings((e as CustomEvent<Section>).detail);
    window.addEventListener("clear-settings", on);
    return () => window.removeEventListener("clear-settings", on);
  }, []);
  useEffect(() => {
    // Windows opened for a program or a file (windows.rs: ?app=…) follow their own address, not the
    // arguments the Clear process was started with.
    if (!live || new URLSearchParams(window.location.search).has("app")) return;
    void invoke<string | null>("launch_app").then((a) => {
      const app = APPS.find((x) => x.id === a)?.id;
      if (app) setActive(app as AppId);
    });
  }, []);
  const current = APPS.find((a) => a.id === active)!;
  // This window's program: Mail (with calendar, contacts, tasks), Docs or Sheets.
  const suite = suiteOf(active);
  useEffect(() => {
    // Docs / Sheets put the file name in front once a file is open.
    if (suite === "mail") {
      document.title = SUITE_TITLE[suite];
      if (live) void getCurrentWindow().setTitle(SUITE_TITLE[suite]).catch(() => {});
    }
  }, [suite]);
  const onSyncState = useCallback((s: SyncState) => setSync(s), []);

  // Cross-app requests (Contacts → Email/Meet, search results, task → source email) switch to the right app.
  useEffect(
    () =>
      onIntent((kind) => {
        setSettings(null);
        setActive(kind === "meet" ? "calendar" : "mail");
      }),
    [],
  );
  useEffect(() => onReminder((r) => setReminders((rs) => [...rs.filter((x) => x.eventId !== r.eventId), r])), []);
  useEffect(() => setTheme(theme), [theme]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "k") {
        e.preventDefault();
        setPalette(true);
      }
      if (e.key === "Escape" && settings && !palette) setSettings(null);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [settings, palette]);

  const open = (app: AppId) => {
    setSettings(null);
    setActive(app);
  };
  const commands: Command[] = useMemo(
    () => [
      { id: "new-message", icon: "ph-pencil-simple-line", label: t("search.cmd.newMessage"), run: () => request({ kind: "compose", to: [] }) },
      { id: "new-event", icon: "ph-calendar-plus", label: t("search.cmd.newEvent"), run: () => request({ kind: "meet", attendees: [] }) },
      { id: "new-contact", icon: "ph-user-plus", label: t("search.cmd.newContact"), run: () => open("contacts") },
      { id: "new-task", icon: "ph-check-square", label: t("search.cmd.newTask"), run: () => open("tasks") },
      { id: "sync", icon: "ph-arrows-clockwise", label: t("search.cmd.sync"), run: () => void mail.sync() },
      { id: "rules", icon: "ph-funnel", label: t("search.cmd.rules"), run: () => setSettings("rules") },
      { id: "ooo", icon: "ph-airplane-tilt", label: t("search.cmd.ooo"), run: () => setSettings("ooo") },
      { id: "import", icon: "ph-file-arrow-down", label: t("search.cmd.import"), run: () => setSettings("data") },
      { id: "settings", icon: "ph-gear", label: t("search.cmd.settings"), run: () => setSettings("accounts") },
      ...THEMES.map((th) => ({ id: `theme-${th.id}`, icon: "ph-palette", label: t("search.cmd.theme", { name: th.name }), run: () => setThemeState(th.id) })),
    ],
    [t],
  );

  return (
    <div className="rk-app">
      <TopBar
        appName={settings ? t("settings.title") : t(`apps.${active}`)}
        search={<SearchTrigger placeholder={t("topbar.search")} shortcut={shortcutLabel("Mod+K")} icon={<i className="ph ph-magnifying-glass" />} onOpen={() => setPalette(true)} />}
        right={
          <>
            <SyncIndicator state={sync} label={t(`topbar.sync.${sync}`)} />
            <button
              type="button"
              className="rk-icon-btn"
              title={t("topbar.settings")}
              aria-label={t("topbar.settings")}
              aria-pressed={!!settings}
              onClick={() => setSettings((s) => (s ? null : "accounts"))}
            >
              <i className="ph ph-gear" />
            </button>
            <Avatar initials="RK" />
          </>
        }
      />
      <div className="rk-body">
        {suite === "mail" && (
          <AppRail
            items={APPS.filter((a) => suiteOf(a.id) === "mail").map((a) => ({ id: a.id, label: t(`apps.${a.id}`), icon: <i className={`ph ${a.icon}`} /> }))}
            active={settings ? "" : active}
            onSelect={(id) => open(id as AppId)}
          />
        )}
        <main className="rk-main">
          {settings ? (
            <Settings key={settings} theme={theme} onTheme={setThemeState} initial={settings} />
          ) : active === "mail" ? (
            <MailApp search={search} onSyncState={onSyncState} />
          ) : active === "calendar" ? (
            <CalendarApp />
          ) : active === "contacts" ? (
            <ContactsApp />
          ) : active === "tasks" ? (
            <TasksApp />
          ) : (
            <Placeholder icon={current.icon} title={`Clear ${t(`apps.${active as string}`)}`} milestone={current.milestone} body={t(`placeholder.${active as string}`)} />
          )}
        </main>
      </div>
      {palette && (
        <SearchPalette
          commands={commands}
          onClose={() => setPalette(false)}
          onOpenApp={(a) => open(a as AppId)}
          onSearchMail={(q) => {
            open("mail");
            setSearch(q);
          }}
        />
      )}
      {update && !settings && <UpdateBanner info={update} onLater={() => setUpdate(null)} />}
      {reminders.length > 0 && (
        <div className="ck-reminders">
          {reminders.map((r) => (
            <ReminderToast key={`${r.eventId}-${r.start}-${r.minutes}`} r={r} onClose={() => setReminders((rs) => rs.filter((x) => x !== r))} />
          ))}
        </div>
      )}
    </div>
  );
}
