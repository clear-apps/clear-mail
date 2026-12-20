// Voting buttons and message recall (REQUIREMENTS M15).
import { invoke } from "@tauri-apps/api/core";
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { live, type Address } from "./api";

export interface VoteCount { choice: string; voters: Address[] }
export interface VotingInfo { choices: string[]; mine: boolean; tally: VoteCount[]; myVote: string | null }
export interface RecallInfo { status: "removed" | "already-read" | "not-found" | "not-verified"; subject: string }

function call<T>(cmd: string, args: Record<string, unknown>, fallback: () => T): Promise<T> {
  return live ? invoke<T>(cmd, args) : Promise.resolve(fallback());
}

export const voting = {
  info: (id: number) => call<VotingInfo | null>("vote_info", { id }, () => null),
  vote: (id: number, choice: string) => call<number>("vote_send", { id, choice }, () => 0),
  recall: (id: number) => call<number>("recall_send", { id }, () => 0),
  recallInfo: (id: number) => call<RecallInfo | null>("recall_info", { id }, () => null),
};

/** Presets offered in Compose (Outlook's defaults, plus custom). */
export const VOTING_PRESETS: string[][] = [["Approve", "Reject"], ["Yes", "No"], ["Yes", "No", "Maybe"]];

/** Reading pane: vote buttons (received) or the tally (sent), plus recall-request status. */
export function VotingBar({ id }: { id: number }) {
  const { t } = useTranslation();
  const [info, setInfo] = useState<VotingInfo | null>(null);
  const [recall, setRecall] = useState<RecallInfo | null>(null);
  const [sent, setSent] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    setInfo(null);
    setRecall(null);
    setSent(null);
    setError(null);
    void voting.info(id).then(setInfo).catch(() => undefined);
    void voting.recallInfo(id).then(setRecall).catch(() => undefined);
  }, [id]);

  return (
    <>
      {recall && (
        <div className={`mk-banner ${recall.status === "not-verified" ? "sec-banner sec-warn" : ""}`} role="note">
          <i className="ph ph-arrow-u-up-left" />
          <span>{t(`mail.recall.status.${recall.status}`, { subject: recall.subject })}</span>
        </div>
      )}
      {info && !info.mine && (
        <div className="mk-banner mk-vote" role="group" aria-label={t("mail.voting.title")}>
          <i className="ph ph-check-square-offset" />
          <span>{sent || info.myVote ? t("mail.voting.voted", { choice: sent ?? info.myVote }) : t("mail.voting.ask")}</span>
          <span className="mk-vote-btns">
            {info.choices.map((c) => (
              <button
                key={c}
                type="button"
                className="btn btn-secondary"
                aria-pressed={(sent ?? info.myVote) === c}
                onClick={async () => {
                  setError(null);
                  try {
                    await voting.vote(id, c);
                    setSent(c);
                  } catch (e) {
                    setError(String(e));
                  }
                }}
              >
                {c}
              </button>
            ))}
          </span>
          {error && <span className="mk-c-error">{error}</span>}
        </div>
      )}
      {info && info.mine && (
        <div className="mk-banner mk-vote" role="group" aria-label={t("mail.voting.title")}>
          <i className="ph ph-chart-bar" />
          <span className="mk-vote-tally">
            {info.tally.map((v) => (
              <span key={v.choice} className="mk-vote-count" title={v.voters.map((x) => x.name || x.email).join(", ")}>
                <b>{v.choice}</b> {v.voters.length}
              </span>
            ))}
            <span className="mk-muted">{t("mail.voting.tallyNote")}</span>
          </span>
        </div>
      )}
    </>
  );
}

/** Compose: pick voting buttons for the message. */
export function VotingMenu({ value, onChange, onClose }: { value: string[]; onChange: (v: string[]) => void; onClose: () => void }) {
  const { t } = useTranslation();
  const [custom, setCustom] = useState(value.length && !VOTING_PRESETS.some((p) => p.join(";") === value.join(";")) ? value.join("; ") : "");
  return (
    <div className="mk-menu mk-vote-menu" role="menu" onMouseDown={(e) => e.stopPropagation()}>
      <div className="mk-menu-label">{t("mail.voting.title")}</div>
      {VOTING_PRESETS.map((p) => (
        <button key={p.join()} type="button" role="menuitemradio" aria-checked={value.join(";") === p.join(";")} onClick={() => (onChange(p), onClose())}>
          <i className={`ph ${value.join(";") === p.join(";") ? "ph-check" : "ph-blank"}`} />
          {p.join(" · ")}
        </button>
      ))}
      <form
        className="mk-tpl-name"
        onSubmit={(e) => {
          e.preventDefault();
          const v = custom.split(/[;,]/).map((x) => x.trim()).filter(Boolean);
          if (v.length >= 2) (onChange(v), onClose());
        }}
      >
        <input className="input" placeholder={t("mail.voting.customPh")} value={custom} onChange={(e) => setCustom(e.target.value)} />
        <button type="submit" className="btn btn-secondary" disabled={custom.split(/[;,]/).filter((x) => x.trim()).length < 2}>
          {t("mail.voting.use")}
        </button>
      </form>
      {value.length > 0 && (
        <>
          <div className="mk-menu-sep" />
          <button type="button" role="menuitem" onClick={() => (onChange([]), onClose())}>
            <i className="ph ph-x" />
            {t("mail.voting.none")}
          </button>
        </>
      )}
    </div>
  );
}
