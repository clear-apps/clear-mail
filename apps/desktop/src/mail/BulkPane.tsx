import { useState } from "react";
import { useTranslation } from "react-i18next";
import type { MailAction } from "./ReadingPane";
import { SnoozeMenu } from "./Pickers";

/** Shown in the reading pane when several messages are selected. */
export function BulkPane({ count, onAction, onClear }: { count: number; onAction: (a: MailAction | "read", until?: number) => void; onClear: () => void }) {
  const { t } = useTranslation();
  const [snooze, setSnooze] = useState(false);
  const actions: [MailAction | "read", string, string][] = [
    ["read", "ph-envelope-simple-open", t("mail.bulk.markRead")],
    ["unread", "ph-envelope-simple", t("mail.actions.markUnread")],
    ["flag", "ph-flag", t("mail.actions.flag")],
    ["pin", "ph-push-pin", t("mail.actions.pin")],
    ["archive", "ph-archive", t("mail.folders.archive")],
    ["move", "ph-folder-simple-dashed", t("mail.actions.move")],
    ["junk", "ph-warning-octagon", t("mail.actions.junk")],
    ["trash", "ph-trash", t("mail.bulk.delete")],
  ];
  return (
    <div className="mk-reading mk-reading-empty mk-bulk">
      <i className="ph ph-stack" />
      <div className="mk-bulk-title">{t("mail.bulk.selected", { count })}</div>
      <div className="mk-bulk-actions">
        {actions.map(([a, icon, label]) => (
          <button key={a} type="button" className="btn btn-secondary" onClick={() => onAction(a)}>
            <i className={`ph ${icon}`} />
            {label}
          </button>
        ))}
        <span className="mk-filter-wrap">
          <button
            type="button"
            className="btn btn-secondary"
            onClick={(e) => {
              e.stopPropagation();
              setSnooze((v) => !v);
            }}
          >
            <i className="ph ph-clock" />
            {t("mail.snooze.title")}
          </button>
          {snooze && (
            <SnoozeMenu
              onPick={(until) => {
                setSnooze(false);
                onAction("snooze", until);
              }}
            />
          )}
        </span>
      </div>
      <button type="button" className="mk-link" onClick={onClear}>
        {t("mail.bulk.clear")}
      </button>
    </div>
  );
}
