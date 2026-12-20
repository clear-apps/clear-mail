import { useEffect, useState, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import type { MessageSummary } from "./api";
import type { MailAction, ReplyKind } from "./ReadingPane";
import { SnoozeMenu } from "./Pickers";
import { CategorizeMenu, useCategories } from "./categories";
import type { Layout } from "./layouts";
import { QuickStepsMenu, type QuickStep } from "./steps";

type RibbonTab = "home" | "view" | "help";
type Menu = "" | "new" | "snooze" | "cat" | "keys" | "steps";

const KEYS: [string, string][] = [
  ["Ctrl+N", "mail.ribbon.newMail"],
  ["Ctrl+R", "mail.actions.reply"],
  ["Ctrl+Shift+R", "mail.actions.replyAll"],
  ["Ctrl+F", "mail.actions.forward"],
  ["Ctrl+Q / Ctrl+U", "mail.ribbon.readUnread"],
  ["Del", "mail.ribbon.delete"],
  ["Backspace", "mail.ribbon.archive"],
  ["Insert", "mail.ribbon.flag"],
  ["Ctrl+Shift+V", "mail.ribbon.move"],
  ["F9", "mail.ribbon.sync"],
  ["Ctrl+K", "mail.ribbon.search"],
];

function Btn({ icon, label, onClick, disabled, on, title }: { icon: string; label: string; onClick: (e: React.MouseEvent) => void; disabled?: boolean; on?: boolean; title?: string }) {
  return (
    <button type="button" className="mk-rb-btn" disabled={disabled} data-on={on || undefined} aria-pressed={on} title={title ?? label} onClick={onClick}>
      <i className={`ph ${icon}`} />
      <span>{label}</span>
    </button>
  );
}
const Sep = () => <span className="mk-rb-sep" aria-hidden />;
const Wrap = ({ children }: { children: ReactNode }) => <span className="mk-filter-wrap">{children}</span>;

/**
 * Outlook-style ribbon above the three panes (Home · View · Help), simplified single-row layout.
 * Every command works on the selected messages; the same commands stay in the reading pane and
 * on the keyboard.
 */
export function MailRibbon({
  selection,
  canReply,
  focusedInbox,
  layout,
  onLayout,
  collapsed,
  onCompose,
  onNewEvent,
  onAction,
  onReply,
  onSync,
  onFocusedInbox,
  onCollapsed,
  onCategorized,
  quickSteps,
  onQuickStep,
  onManageSteps,
  onSweep,
  onIgnore,
}: {
  selection: MessageSummary[];
  canReply: boolean;
  focusedInbox: boolean;
  layout: Layout;
  onLayout: (l: Layout) => void;
  collapsed: boolean;
  onCompose: () => void;
  onNewEvent: () => void;
  onAction: (a: MailAction | "read", until?: number) => void;
  onReply: (k: ReplyKind) => void;
  onSync: () => void;
  onFocusedInbox: (v: boolean) => void;
  onCollapsed: (v: boolean) => void;
  onCategorized: () => void;
  quickSteps: QuickStep[];
  onQuickStep: (s: QuickStep) => void;
  onManageSteps: () => void;
  onSweep: () => void;
  onIgnore: () => void;
}) {
  const { t } = useTranslation();
  const [tab, setTab] = useState<RibbonTab>("home");
  const [menu, setMenu] = useState<Menu>("");
  const [cats, reloadCats] = useCategories();
  const none = selection.length === 0;
  const allRead = selection.length > 0 && selection.every((m) => m.seen);
  const allFlagged = selection.length > 0 && selection.every((m) => m.flagged);
  const allPinned = selection.length > 0 && selection.every((m) => m.pinned);

  useEffect(() => {
    if (!menu) return;
    const close = () => setMenu("");
    window.addEventListener("click", close);
    return () => window.removeEventListener("click", close);
  }, [menu]);

  const toggle = (m: Menu) => (e: React.MouseEvent) => {
    e.stopPropagation();
    setMenu((x) => (x === m ? "" : m));
  };

  return (
    <div className="mk-ribbon" role="toolbar" aria-label={t("mail.ribbon.label")}>
      <div className="mk-rb-tabs" role="tablist">
        {(["home", "view", "help"] as const).map((k) => (
          <button
            key={k}
            type="button"
            role="tab"
            aria-selected={tab === k}
            className="mk-rb-tab"
            onClick={() => {
              setTab(k);
              if (collapsed) onCollapsed(false);
            }}
          >
            {t(`mail.ribbon.tabs.${k}`)}
          </button>
        ))}
        <button type="button" className="mk-icon mk-rb-collapse" title={collapsed ? t("mail.ribbon.expand") : t("mail.ribbon.collapse")} onClick={() => onCollapsed(!collapsed)}>
          <i className={`ph ${collapsed ? "ph-caret-down" : "ph-caret-up"}`} />
        </button>
      </div>

      {!collapsed && (
        <div className="mk-rb-row">
          {tab === "home" && (
            <>
              <span className="mk-rb-split">
                <button type="button" className="btn btn-primary mk-rb-new" onClick={onCompose}>
                  <i className="ph ph-pencil-simple-line" />
                  {t("mail.ribbon.newMail")}
                </button>
                <Wrap>
                  <button type="button" className="btn btn-primary mk-rb-new-more" aria-label={t("mail.ribbon.newMore")} onClick={toggle("new")}>
                    <i className="ph ph-caret-down" />
                  </button>
                  {menu === "new" && (
                    <div className="mk-menu mk-rb-menu" role="menu">
                      <button type="button" onClick={onCompose}>
                        <i className="ph ph-envelope-simple" />
                        {t("mail.ribbon.newMail")}
                      </button>
                      <button type="button" onClick={onNewEvent}>
                        <i className="ph ph-calendar-plus" />
                        {t("mail.ribbon.newEvent")}
                      </button>
                    </div>
                  )}
                </Wrap>
              </span>
              <Sep />
              <Btn icon="ph-trash" label={t("mail.ribbon.delete")} disabled={none} onClick={() => onAction("trash")} />
              <Btn icon="ph-archive" label={t("mail.ribbon.archive")} disabled={none} onClick={() => onAction("archive")} />
              <Btn icon="ph-shield-warning" label={t("mail.ribbon.report")} disabled={none} onClick={() => onAction("junk")} />
              <Btn icon="ph-folder-simple-dashed" label={t("mail.ribbon.move")} disabled={none} onClick={() => onAction("move")} />
              <Sep />
              <Btn icon="ph-arrow-bend-up-left" label={t("mail.actions.reply")} disabled={!canReply} onClick={() => onReply("reply")} />
              <Btn icon="ph-arrow-bend-double-up-left" label={t("mail.actions.replyAll")} disabled={!canReply} onClick={() => onReply("replyAll")} />
              <Btn icon="ph-arrow-bend-up-right" label={t("mail.actions.forward")} disabled={!canReply} onClick={() => onReply("forward")} />
              <Sep />
              <Btn
                icon={allRead ? "ph-envelope-simple" : "ph-envelope-simple-open"}
                label={allRead ? t("mail.ribbon.markUnread") : t("mail.ribbon.markRead")}
                disabled={none}
                onClick={() => onAction(allRead ? "unread" : "read")}
              />
              <Btn icon={allFlagged ? "ph-fill ph-flag" : "ph-flag"} label={allFlagged ? t("mail.actions.unflag") : t("mail.ribbon.flag")} on={allFlagged} disabled={none} onClick={() => onAction("flag")} />
              <Btn icon="ph-push-pin" label={allPinned ? t("mail.actions.unpin") : t("mail.ribbon.pin")} on={allPinned} disabled={none} onClick={() => onAction("pin")} />
              <Wrap>
                <Btn icon="ph-clock" label={t("mail.ribbon.snooze")} disabled={none} onClick={toggle("snooze")} />
                {menu === "snooze" && (
                  <SnoozeMenu
                    onPick={(until) => {
                      setMenu("");
                      onAction("snooze", until);
                    }}
                  />
                )}
              </Wrap>
              <Wrap>
                <Btn icon="ph-tag" label={t("mail.ribbon.categorize")} disabled={none} onClick={toggle("cat")} />
                {menu === "cat" && (
                  <CategorizeMenu
                    ids={selection.map((m) => m.id)}
                    current={selection.length === 1 ? selection[0].categories : []}
                    cats={cats}
                    onDone={() => {
                      setMenu("");
                      reloadCats();
                      onCategorized();
                    }}
                  />
                )}
              </Wrap>
              <Btn icon="ph-check-square" label={t("mail.ribbon.task")} disabled={none} onClick={() => onAction("task")} />
              <Sep />
              <Wrap>
                <Btn icon="ph-lightning" label={t("mail.steps.ribbon")} onClick={toggle("steps")} />
                {menu === "steps" && (
                  <QuickStepsMenu
                    list={quickSteps}
                    disabled={none}
                    onRun={(s) => {
                      setMenu("");
                      onQuickStep(s);
                    }}
                    onManage={() => {
                      setMenu("");
                      onManageSteps();
                    }}
                  />
                )}
              </Wrap>
              <Btn icon="ph-broom" label={t("mail.sweep.ribbon")} disabled={selection.length !== 1} onClick={onSweep} />
              <Btn icon="ph-speaker-simple-slash" label={t("mail.ignore.ribbon")} title={t("mail.ignore.tip")} disabled={selection.length !== 1} onClick={onIgnore} />
              <Sep />
              <Btn icon="ph-arrows-clockwise" label={t("mail.ribbon.sync")} title={`${t("mail.ribbon.sync")} (F9)`} onClick={onSync} />
            </>
          )}

          {tab === "view" && (
            <>
              <Btn icon="ph-columns" label={t("mail.layout.classic")} title={t("mail.layout.classicTip")} on={layout === "classic"} onClick={() => onLayout("classic")} />
              <Btn icon="ph-list-checks" label={t("mail.layout.triaged")} title={t("mail.layout.triagedTip")} on={layout === "triaged"} onClick={() => onLayout("triaged")} />
              <Btn icon="ph-sun-horizon" label={t("mail.layout.today")} title={t("mail.layout.todayTip")} on={layout === "today"} onClick={() => onLayout("today")} />
              <Sep />
              <Btn icon="ph-tray" label={t("mail.ribbon.focusedInbox")} on={focusedInbox} disabled={layout !== "classic"} onClick={() => onFocusedInbox(!focusedInbox)} />
              <Sep />
              <Btn icon="ph-arrows-clockwise" label={t("mail.ribbon.sync")} onClick={onSync} />
            </>
          )}

          {tab === "help" && (
            <>
              <Wrap>
                <Btn icon="ph-keyboard" label={t("mail.ribbon.shortcuts")} onClick={toggle("keys")} />
                {menu === "keys" && (
                  <div className="mk-menu mk-rb-menu mk-rb-keys" role="menu" onClick={(e) => e.stopPropagation()}>
                    {KEYS.map(([k, label]) => (
                      <div key={k} className="mk-rb-key">
                        <span>{t(label)}</span>
                        <kbd>{k}</kbd>
                      </div>
                    ))}
                  </div>
                )}
              </Wrap>
            </>
          )}
        </div>
      )}
    </div>
  );
}
