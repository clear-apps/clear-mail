import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import type { MessageSummary } from "./api";
import type { MailAction, ReplyKind } from "./ReadingPane";

/** Right-click menu on messages in the list: the everyday actions, on the selected messages. */
export function MessageMenu({
  x,
  y,
  messages,
  inJunk,
  onAction,
  onReply,
  onClose,
}: {
  x: number;
  y: number;
  /** The messages the menu acts on (the selection, or the row that was right-clicked). */
  messages: MessageSummary[];
  inJunk: boolean;
  onAction: (a: MailAction | "read", until?: number) => void;
  onReply: (k: ReplyKind) => void;
  onClose: () => void;
}) {
  const { t } = useTranslation();
  const ref = useRef<HTMLDivElement>(null);
  const [pos, setPos] = useState({ left: x, top: y });

  // Keep the menu inside the window.
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    const r = el.getBoundingClientRect();
    setPos({ left: Math.max(4, Math.min(x, window.innerWidth - r.width - 4)), top: Math.max(4, Math.min(y, window.innerHeight - r.height - 4)) });
  }, [x, y]);

  useEffect(() => {
    const close = (e: Event) => {
      if (e instanceof KeyboardEvent && e.key !== "Escape") return;
      if (e instanceof MouseEvent && ref.current?.contains(e.target as Node)) return;
      onClose();
    };
    window.addEventListener("mousedown", close);
    window.addEventListener("keydown", close);
    window.addEventListener("blur", onClose);
    window.addEventListener("resize", onClose);
    return () => {
      window.removeEventListener("mousedown", close);
      window.removeEventListener("keydown", close);
      window.removeEventListener("blur", onClose);
      window.removeEventListener("resize", onClose);
    };
  }, [onClose]);

  const one = messages.length === 1;
  const allRead = messages.every((m) => m.seen);
  const allFlagged = messages.every((m) => m.flagged);
  const allPinned = messages.every((m) => m.pinned);
  const tomorrow = () => {
    const d = new Date();
    d.setDate(d.getDate() + 1);
    d.setHours(8, 0, 0, 0);
    return Math.floor(d.getTime() / 1000);
  };
  const item = (icon: string, label: string, run: () => void, danger = false) => (
    <button
      type="button"
      role="menuitem"
      style={danger ? { color: "oklch(0.72 0.15 25)" } : undefined}
      onClick={() => {
        onClose();
        run();
      }}
    >
      <i className={`ph ${icon}`} />
      {label.replace(/\s*\(.*\)$/, "")}
    </button>
  );

  return (
    <div ref={ref} className="mk-menu mk-ctx" role="menu" style={{ position: "fixed", left: pos.left, top: pos.top, right: "auto", zIndex: 60 }} onContextMenu={(e) => e.preventDefault()}>
      {one && (
        <>
          {item("ph-arrow-bend-up-left", t("mail.actions.reply"), () => onReply("reply"))}
          {item("ph-arrow-bend-double-up-left", t("mail.actions.replyAll"), () => onReply("replyAll"))}
          {item("ph-arrow-bend-up-right", t("mail.actions.forward"), () => onReply("forward"))}
          <div className="mk-menu-sep" />
        </>
      )}
      {allRead ? item("ph-envelope-simple", t("mail.actions.markUnread"), () => onAction("unread")) : item("ph-envelope-simple-open", t("mail.actions.markRead"), () => onAction("read"))}
      {item(allFlagged ? "ph-flag-banner" : "ph-flag", allFlagged ? t("mail.actions.unflag") : t("mail.actions.flag"), () => onAction("flag"))}
      {item("ph-push-pin", allPinned ? t("mail.actions.unpin") : t("mail.actions.pin"), () => onAction("pin"))}
      {item("ph-clock", t("mail.actions.snoozeTomorrow"), () => onAction("snooze", tomorrow()))}
      {item("ph-check-square", t("mail.actions.createTask"), () => onAction("task"))}
      <div className="mk-menu-sep" />
      {item("ph-folder-simple-dashed", t("mail.actions.move"), () => onAction("move"))}
      {item("ph-archive", t("mail.actions.archive"), () => onAction("archive"))}
      {inJunk ? item("ph-tray", t("mail.actions.notJunk"), () => onAction("notJunk")) : item("ph-warning-octagon", t("mail.actions.junk"), () => onAction("junk"))}
      {item("ph-trash", t("mail.actions.delete"), () => onAction("trash"), true)}
    </div>
  );
}
