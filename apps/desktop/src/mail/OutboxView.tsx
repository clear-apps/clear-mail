import { useTranslation } from "react-i18next";
import type { OutboxItem } from "./api";
import { displayName } from "./format";

/** Outbox: queued (send later / offline) and failed messages, with retry, edit and cancel. */
export function OutboxView({
  items,
  onRetry,
  onEdit,
}: {
  items: OutboxItem[];
  onRetry: (id: number) => void;
  onEdit: (id: number) => void;
}) {
  const { t } = useTranslation();
  return (
    <div className="mk-list">
      <div className="mk-list-head">
        <span className="mk-tab" aria-selected>
          {t("mail.folders.outbox")}
        </span>
      </div>
      <div className="mk-divider" />
      <div className="mk-list-scroll">
        {items.map((o) => (
          <div key={o.id} className="mk-row mk-outbox-row" data-status={o.status}>
            <div className="mk-avatar">
              <i className={`ph ${o.status === "failed" ? "ph-warning-circle" : o.status === "sending" ? "ph-paper-plane-tilt" : "ph-clock"}`} />
            </div>
            <div className="mk-row-main">
              <div className="mk-row-top">
                <span className="mk-row-from">{o.to.map(displayName).join(", ") || t("mail.noRecipients")}</span>
                <span className="mk-row-time">
                  {o.status === "sending" ? t("mail.outbox.sending") : new Date(o.sendAt * 1000).toLocaleString("en-GB", { weekday: "short", day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" })}
                </span>
              </div>
              <div className="mk-row-subject">
                <span>{o.subject || t("mail.noSubject")}</span>
              </div>
              {o.lastError && <div className="mk-row-preview mk-outbox-err" title={o.lastError}>{o.lastError}</div>}
              <div className="mk-outbox-actions">
                {o.status !== "sending" && (
                  <>
                    <button type="button" className="mk-link" onClick={() => onRetry(o.id)}>
                      {t("mail.outbox.sendNow")}
                    </button>
                    <button type="button" className="mk-link" onClick={() => onEdit(o.id)}>
                      {t("mail.outbox.edit")}
                    </button>
                  </>
                )}
              </div>
            </div>
          </div>
        ))}
        {items.length === 0 && (
          <div className="mk-empty">
            <i className="ph ph-check-circle" />
            {t("mail.outbox.empty")}
          </div>
        )}
      </div>
    </div>
  );
}
