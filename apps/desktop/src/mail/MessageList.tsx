import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import type { MessageSummary } from "./api";
import { displayName, initials, listTime } from "./format";
import { CategoryChips, catColor, useCategories } from "./categories";

export type Tab = "focused" | "other";
export type Filter = "" | "unread" | "flagged" | "attachments" | "snoozed" | `category:${string}`;

/** Drag payload type for moving messages onto a folder. */
export const DRAG_TYPE = "application/x-clear-messages";

/** 360px message list (Mail 1a): Focused / Other tabs, filter, rows with avatar, sender, time, subject, preview. */
export function MessageList({
  title,
  messages,
  selected,
  focus,
  tab,
  showTabs,
  filter,
  loading,
  onTab,
  onFilter,
  onSelect,
  onMore,
  onToggleFlag,
  onContextMenu,
}: {
  title?: string;
  messages: MessageSummary[];
  /** Selected ids (multi-select with Ctrl/⌘ and Shift). */
  selected: number[];
  /** The message shown in the reading pane. */
  focus: number | null;
  tab: Tab;
  showTabs: boolean;
  filter: Filter;
  loading: boolean;
  onTab: (t: Tab) => void;
  onFilter: (f: Filter) => void;
  onSelect: (id: number, mod: { toggle: boolean; range: boolean }) => void;
  onMore: () => void;
  onToggleFlag: (m: MessageSummary) => void;
  /** Right-click on a row (screen position). */
  onContextMenu?: (m: MessageSummary, x: number, y: number) => void;
}) {
  const { t } = useTranslation();
  const [menu, setMenu] = useState(false);
  const [cats] = useCategories();
  const scroller = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!menu) return;
    const close = () => setMenu(false);
    window.addEventListener("click", close);
    return () => window.removeEventListener("click", close);
  }, [menu]);

  // Keep the focused row visible during keyboard navigation.
  useEffect(() => {
    scroller.current?.querySelector('[data-focus="true"]')?.scrollIntoView({ block: "nearest" });
  }, [focus]);

  return (
    <div className="mk-list">
      <div className="mk-list-head">
        {showTabs ? (
          (["focused", "other"] as Tab[]).map((k) => (
            <button key={k} type="button" className="mk-tab" aria-selected={tab === k} onClick={() => onTab(k)}>
              {t(`mail.tabs.${k}`)}
            </button>
          ))
        ) : (
          <span className="mk-tab" aria-selected>
            {title}
          </span>
        )}
        <div className="mk-filter-wrap">
          <button
            type="button"
            className="mk-icon"
            aria-pressed={filter !== ""}
            title={t("mail.filter.title")}
            onClick={(e) => {
              e.stopPropagation();
              setMenu((m) => !m);
            }}
          >
            <i className={`ph ${filter ? "ph-funnel-simple-x" : "ph-funnel-simple"}`} />
          </button>
          {menu && (
            <div className="mk-menu" role="menu">
              {(["", "unread", "flagged", "attachments", "snoozed"] as Filter[]).map((f) => (
                <button key={f || "all"} type="button" role="menuitemradio" aria-checked={filter === f} onClick={() => onFilter(f)}>
                  <i className={`ph ${filter === f ? "ph-check" : "ph-blank"}`} />
                  {t(`mail.filter.${f || "all"}`)}
                </button>
              ))}
              {cats.length > 0 && <div className="mk-menu-label">{t("categories.title")}</div>}
              {cats.map((c) => (
                <button key={c.keyword} type="button" role="menuitemradio" aria-checked={filter === `category:${c.keyword}`} onClick={() => onFilter(`category:${c.keyword}`)}>
                  <span className="mk-cat-dot" style={{ background: catColor(c.hue) }} />
                  {c.name}
                </button>
              ))}
            </div>
          )}
        </div>
      </div>
      <div className="mk-divider" />
      <div
        className="mk-list-scroll"
        ref={scroller}
        role="listbox"
        aria-multiselectable
        aria-label={t("mail.messages")}
        onScroll={(e) => {
          const el = e.currentTarget;
          if (el.scrollHeight - el.scrollTop - el.clientHeight < 200) onMore();
        }}
      >
        {messages.map((m) => {
          const isSel = selected.includes(m.id);
          return (
            <div
              key={m.id}
              role="option"
              aria-selected={isSel}
              data-focus={m.id === focus}
              className="mk-row"
              data-unread={!m.seen}
              draggable
              onDragStart={(e) => {
                const ids = isSel ? selected : [m.id];
                e.dataTransfer.setData(DRAG_TYPE, JSON.stringify({ ids, accountId: m.accountId }));
                e.dataTransfer.effectAllowed = "move";
              }}
              onClick={(e) => onSelect(m.id, { toggle: e.ctrlKey || e.metaKey, range: e.shiftKey })}
              onContextMenu={(e) => {
                if (!onContextMenu) return;
                e.preventDefault();
                onContextMenu(m, e.clientX, e.clientY);
              }}
            >
              <div className="mk-avatar">{initials(m.from)}</div>
              <div className="mk-row-main">
                <div className="mk-row-top">
                  <span className="mk-row-from">{displayName(m.from) || t("mail.noSender")}</span>
                  <CategoryChips keywords={m.categories} cats={cats} small />
                  {m.pinned && <i className="ph-fill ph-push-pin mk-pin" title={t("mail.actions.pinned")} />}
                  {m.threadCount > 1 && <span className="mk-row-count">{m.threadCount}</span>}
                  <span className="mk-row-time">
                    {m.snoozedUntil ? (
                      <span title={t("mail.snooze.until", { when: new Date(m.snoozedUntil * 1000).toLocaleString("en-GB") })}>
                        <i className="ph ph-clock" /> {listTime(m.snoozedUntil, t)}
                      </span>
                    ) : (
                      listTime(m.date, t)
                    )}
                  </span>
                </div>
                <div className="mk-row-subject">
                  {m.hasInvite && <i className="ph ph-calendar-blank" title={t("calendar.invite.label")} />}
                  {m.answered && <i className="ph ph-arrow-bend-up-left" title={t("mail.replied")} />}
                  <span>{m.subject || t("mail.noSubject")}</span>
                  {m.hasAttachments && <i className="ph ph-paperclip" />}
                </div>
                <div className="mk-row-preview">{m.preview}</div>
              </div>
              <button
                type="button"
                className="mk-row-flag"
                data-on={m.flagged}
                title={m.flagged ? t("mail.actions.unflag") : t("mail.actions.flag")}
                onClick={(e) => {
                  e.stopPropagation();
                  onToggleFlag(m);
                }}
              >
                <i className={`ph${m.flagged ? "-fill" : ""} ph-flag`} />
              </button>
            </div>
          );
        })}
        {messages.length === 0 && !loading && (
          <div className="mk-empty">
            <i className="ph ph-tray" />
            {filter ? t("mail.emptyFiltered") : t("mail.emptyFolder")}
          </div>
        )}
        {loading && <div className="mk-empty mk-loading">{t("mail.loading")}</div>}
      </div>
    </div>
  );
}
