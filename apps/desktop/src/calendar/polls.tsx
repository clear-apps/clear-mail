// Meeting polls by email (REQUIREMENTS M11 "Equivalent"): propose times, everyone answers by
// email (from Clear or any mail app), Clear counts and sends the invitation. No server.
import { invoke } from "@tauri-apps/api/core";
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { live, mail, onMailChanged, type Account, type Address } from "../mail/api";
import { cal, type Attendee } from "./api";
import { AttendeeInput } from "./EventEditor";
import { addDays, fromInputs, startOfDay, toDateInput, toTimeInput, ts } from "./dates";

export interface Poll {
  id: string;
  code: string;
  accountId: string;
  title: string;
  location: string;
  note: string;
  minutes: number;
  options: number[];
  invitees: Address[];
  created: number;
  status: "open" | "scheduled" | "cancelled";
  chosen: number | null;
  holds: number[];
  eventId: number | null;
}
export interface Voter { who: Address; answers: string[]; at: number }
export interface PollState { poll: Poll; voters: Voter[]; counts: [number, number, number][]; best: number | null }
export interface PollInvite { code: string; options: number[]; minutes: number; organizer: Address; mine: string[]; busy: boolean[] }

const demoPoll: Poll = {
  id: "demo-poll",
  code: "K7Q2MX",
  accountId: "demo",
  title: "Q1 budget kick-off",
  location: "Board Room",
  note: "",
  minutes: 45,
  options: [new Date(2026, 10, 17, 10).getTime() / 1000, new Date(2026, 10, 17, 15).getTime() / 1000, new Date(2026, 10, 18, 11).getTime() / 1000],
  invitees: [
    { name: "Ioana Marin", email: "ioana.marin@example.com" },
    { name: "Radu Popa", email: "radu.popa@example.com" },
    { name: "Ana Stoica", email: "ana.stoica@example.com" },
  ],
  created: 0,
  status: "open",
  chosen: null,
  holds: [],
  eventId: null,
};

function call<T>(cmd: string, args: Record<string, unknown>, fallback: () => T): Promise<T> {
  return live ? invoke<T>(cmd, args) : Promise.resolve(fallback());
}

export const polls = {
  list: () => call<Poll[]>("poll_list", {}, () => [demoPoll]),
  create: (input: { accountId: string; title: string; location: string; note: string; minutes: number; options: number[]; invitees: Address[]; hold: boolean }) =>
    call<Poll>("poll_create", { input }, () => demoPoll),
  state: (id: string) =>
    call<PollState>("poll_state", { id }, () => ({
      poll: demoPoll,
      voters: [
        { who: demoPoll.invitees[0], answers: ["yes", "yes", "no"], at: 0 },
        { who: demoPoll.invitees[1], answers: ["maybe", "yes", ""], at: 0 },
      ],
      counts: [
        [1, 1, 0],
        [2, 0, 0],
        [0, 0, 1],
      ],
      best: 1,
    })),
  schedule: (id: string, option: number) => call<number>("poll_schedule", { id, option }, () => 1),
  cancel: (id: string, notify: boolean) => call<void>("poll_cancel", { id, notify }, () => undefined),
  invite: (messageId: number) => call<PollInvite | null>("poll_invite", { messageId }, () => null),
  answer: (messageId: number, answers: string[]) => call<number>("poll_answer", { messageId, answers }, () => 0),
};

const when = (t: number, minutes: number) => {
  const s = new Date(t * 1000);
  const e = new Date((t + minutes * 60) * 1000);
  return `${s.toLocaleDateString("en-GB", { weekday: "short", day: "numeric", month: "short" })}, ${s.toLocaleTimeString("en-GB", { hour: "2-digit", minute: "2-digit" })}–${e.toLocaleTimeString("en-GB", { hour: "2-digit", minute: "2-digit" })}`;
};

const MARK: Record<string, string> = { yes: "ph-check-circle", maybe: "ph-question", no: "ph-x-circle", "": "ph-minus" };

/** New poll: title, people, 2–10 times (with free-time suggestions), optional holds. */
export function PollEditor({ onClose, onSent }: { onClose: () => void; onSent: (p: Poll) => void }) {
  const { t } = useTranslation();
  const [accounts, setAccounts] = useState<Account[]>([]);
  const [accountId, setAccountId] = useState("");
  const [title, setTitle] = useState("");
  const [location, setLocation] = useState("");
  const [note, setNote] = useState("");
  const [minutes, setMinutes] = useState(30);
  const [people, setPeople] = useState<Attendee[]>([]);
  const [options, setOptions] = useState<number[]>([]);
  const [day, setDay] = useState(() => toDateInput(addDays(new Date(), 1)));
  const [time, setTime] = useState("10:00");
  const [sugg, setSugg] = useState<number[]>([]);
  const [hold, setHold] = useState(true);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);

  useEffect(() => {
    void mail.accounts().then((a) => {
      const real = a.filter((x) => x.protocol !== "local" && x.protocol !== "dav");
      setAccounts(real);
      setAccountId((id) => id || real[0]?.id || "");
    });
  }, []);
  useEffect(() => {
    const d = startOfDay(fromInputs(day, "00:00"));
    void cal
      .suggest(
        people.map((p) => p.email),
        ts(d),
        minutes,
      )
      .then(setSugg)
      .catch(() => setSugg([]));
  }, [day, minutes, people]);

  const add = (t0: number) => setOptions((o) => (o.includes(t0) || o.length >= 10 ? o : [...o, t0].sort((a, b) => a - b)));
  const send = async () => {
    setBusy(true);
    setErr(null);
    try {
      const p = await polls.create({ accountId, title, location, note, minutes, options, invitees: people.map((p) => ({ name: p.name, email: p.email })), hold });
      onSent(p);
    } catch (e) {
      setErr(String(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="dialog-backdrop mk-setup-backdrop" onMouseDown={(x) => x.target === x.currentTarget && onClose()}>
      <div className="ck-editor ck-poll-editor" role="dialog" aria-label={t("polls.new")}>
        <div className="ck-editor-form">
          <div className="ck-editor-head">
            <span className="ck-editor-title">{t("polls.new")}</span>
            <button type="button" className="mk-icon" aria-label={t("common.cancel")} onClick={onClose}>
              <i className="ph ph-x" />
            </button>
          </div>
          <div className="mk-help">{t("polls.intro")}</div>
          <input className="input" placeholder={t("polls.titlePh")} value={title} onChange={(e) => setTitle(e.target.value)} aria-label={t("polls.title")} />
          <AttendeeInput value={people} onChange={setPeople} />
          <div className="ck-poll-row">
            <input className="input" placeholder={t("polls.locationPh")} value={location} onChange={(e) => setLocation(e.target.value)} aria-label={t("polls.location")} />
            <select className="input" value={minutes} onChange={(e) => setMinutes(Number(e.target.value))} aria-label={t("polls.duration")}>
              {[15, 30, 45, 60, 90, 120].map((m) => (
                <option key={m} value={m}>
                  {t("polls.minutes", { n: m })}
                </option>
              ))}
            </select>
            {accounts.length > 1 && (
              <select className="input" value={accountId} onChange={(e) => setAccountId(e.target.value)} aria-label={t("polls.from")}>
                {accounts.map((a) => (
                  <option key={a.id} value={a.id}>
                    {a.email}
                  </option>
                ))}
              </select>
            )}
          </div>
          <div className="rk-label">{t("polls.times", { n: options.length })}</div>
          <div className="ck-poll-row">
            <input className="input" type="date" value={day} onChange={(e) => setDay(e.target.value)} aria-label={t("polls.day")} />
            <input className="input" type="time" value={time} step={900} onChange={(e) => setTime(e.target.value)} aria-label={t("polls.time")} />
            <button type="button" className="btn btn-secondary" onClick={() => add(ts(fromInputs(day, time)))}>
              <i className="ph ph-plus" /> {t("polls.addTime")}
            </button>
          </div>
          {sugg.length > 0 && (
            <div className="ck-sugg">
              <span className="mk-muted">{people.length ? t("polls.freeAll") : t("polls.freeMe")}</span>
              {sugg.map((s) => (
                <button key={s} type="button" className="ck-sugg-chip" data-on={options.includes(s)} onClick={() => add(s)}>
                  <i className="ph ph-sparkle" />
                  {toTimeInput(new Date(s * 1000))}
                </button>
              ))}
            </div>
          )}
          <div className="ck-poll-options">
            {options.map((o, i) => (
              <div key={o} className="ck-poll-option">
                <span className="ck-poll-n">{i + 1}.</span>
                <span>{when(o, minutes)}</span>
                <button type="button" className="mk-icon" aria-label={t("polls.remove")} onClick={() => setOptions((x) => x.filter((y) => y !== o))}>
                  <i className="ph ph-x" />
                </button>
              </div>
            ))}
            {options.length === 0 && <div className="mk-muted">{t("polls.noTimes")}</div>}
          </div>
          <textarea className="input" rows={2} placeholder={t("polls.notePh")} value={note} onChange={(e) => setNote(e.target.value)} aria-label={t("polls.note")} />
          <label className="ck-check">
            <input type="checkbox" checked={hold} onChange={(e) => setHold(e.target.checked)} />
            {t("polls.hold")}
          </label>
          {err && <div className="mk-c-error">{err}</div>}
          <div className="ck-editor-actions">
            <button type="button" className="btn btn-ghost" onClick={onClose}>
              {t("common.cancel")}
            </button>
            <button type="button" className="btn btn-primary" disabled={busy || !accountId || options.length < 2 || people.length === 0} onClick={() => void send()}>
              <i className="ph ph-paper-plane-tilt" /> {t("polls.send")}
            </button>
          </div>
        </div>
      </div>
    </div>
  );
}

/** Calendar sidebar: open polls with the answers so far; pick the time to send the invitation. */
export function PollsPanel({ reloadKey, onScheduled }: { reloadKey: number; onScheduled: () => void }) {
  const { t } = useTranslation();
  const [list, setList] = useState<Poll[]>([]);
  const [open, setOpen] = useState<string | null>(null);
  const [state, setState] = useState<PollState | null>(null);
  const [msg, setMsg] = useState<string | null>(null);
  const load = () => void polls.list().then((l) => setList(l.filter((p) => p.status === "open" || p.created > Date.now() / 1000 - 7 * 86400).sort((a, b) => b.created - a.created)));
  useEffect(load, [reloadKey]);
  useEffect(() => onMailChanged((k) => (k === "polls" || k === "messages") && load()), []);
  useEffect(() => {
    if (!open) return setState(null);
    let stale = false;
    const get = () => void polls.state(open).then((s) => !stale && setState(s));
    get();
    const off = onMailChanged((k) => k === "messages" && get());
    return () => {
      stale = true;
      off();
    };
  }, [open]);
  if (list.length === 0) return null;
  return (
    <div className="ck-group">
      <div className="ck-group-head">{t("polls.panel")}</div>
      {list.map((p) => (
        <div key={p.id} className="ck-poll" data-status={p.status}>
          <button type="button" className="ck-poll-head" aria-expanded={open === p.id} onClick={() => setOpen(open === p.id ? null : p.id)}>
            <i className={`ph ${p.status === "scheduled" ? "ph-calendar-check" : p.status === "cancelled" ? "ph-calendar-x" : "ph-list-checks"}`} />
            <span className="ck-poll-title">{p.title}</span>
            <span className="mk-muted">{p.status === "open" ? t("polls.waiting", { n: p.invitees.length }) : t(`polls.status.${p.status}`)}</span>
          </button>
          {open === p.id && state && (
            <div className="ck-poll-body">
              {state.poll.options.map((o, i) => (
                <div key={o} className="ck-poll-opt" data-best={state.best === i}>
                  <div className="ck-poll-when">{when(o, p.minutes)}</div>
                  <div className="ck-poll-votes">
                    <span title={t("polls.yes")}>
                      <i className="ph ph-check-circle" /> {state.counts[i][0]}
                    </span>
                    <span title={t("polls.maybe")}>
                      <i className="ph ph-question" /> {state.counts[i][1]}
                    </span>
                    <span title={t("polls.no")}>
                      <i className="ph ph-x-circle" /> {state.counts[i][2]}
                    </span>
                    {p.status === "open" && (
                      <button
                        type="button"
                        className="btn btn-secondary ck-poll-pick"
                        onClick={async () => {
                          try {
                            await polls.schedule(p.id, i);
                            setMsg(t("polls.scheduled", { when: when(o, p.minutes) }));
                            load();
                            onScheduled();
                          } catch (e) {
                            setMsg(String(e));
                          }
                        }}
                      >
                        {t("polls.pick")}
                      </button>
                    )}
                  </div>
                </div>
              ))}
              <div className="ck-poll-voters">
                {state.voters.map((v) => (
                  <div key={v.who.email} className="ck-poll-voter" title={v.who.email}>
                    <span className="ck-poll-name">{v.who.name || v.who.email}</span>
                    {v.answers.map((a, i) => (
                      <i key={i} className={`ph ${MARK[a] ?? "ph-minus"}`} data-a={a} />
                    ))}
                  </div>
                ))}
                {state.voters.length === 0 && <div className="mk-muted">{t("polls.noAnswers")}</div>}
                {p.invitees.length > state.voters.length && (
                  <div className="mk-muted">{t("polls.notYet", { names: p.invitees.filter((x) => !state.voters.some((v) => v.who.email.toLowerCase() === x.email.toLowerCase())).map((x) => x.name || x.email).join(", ") })}</div>
                )}
              </div>
              {p.status === "open" && (
                <button
                  type="button"
                  className="mk-link"
                  onClick={async () => {
                    await polls.cancel(p.id, true);
                    load();
                    onScheduled();
                  }}
                >
                  {t("polls.cancel")}
                </button>
              )}
            </div>
          )}
        </div>
      ))}
      {msg && <div className="mk-help">{msg}</div>}
    </div>
  );
}

/** Reading pane: answer a poll received by email (Clear users), with my calendar shown per time. */
export function PollCard({ id }: { id: number }) {
  const { t } = useTranslation();
  const [inv, setInv] = useState<PollInvite | null>(null);
  const [ans, setAns] = useState<string[]>([]);
  const [sent, setSent] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  useEffect(() => {
    setInv(null);
    setSent(false);
    setErr(null);
    void polls
      .invite(id)
      .then((i) => {
        setInv(i);
        if (i) setAns(i.mine.map((m, k) => m || (i.busy[k] ? "no" : "")));
      })
      .catch(() => undefined);
  }, [id]);
  if (!inv) return null;
  const answered = inv.mine.some((m) => m);
  return (
    <div className="mk-poll-card">
      <div className="mk-poll-head">
        <i className="ph ph-list-checks" />
        <span>{answered ? t("polls.cardAnswered") : t("polls.cardAsk", { name: inv.organizer.name || inv.organizer.email })}</span>
      </div>
      {inv.options.map((o, i) => (
        <div key={o} className="mk-poll-row">
          <span className="mk-poll-when">{when(o, inv.minutes)}</span>
          {inv.busy[i] && <span className="mk-poll-busy">{t("polls.youreBusy")}</span>}
          <span className="seg mk-poll-seg">
            {(["yes", "maybe", "no"] as const).map((a) => (
              <label key={a} className="seg-opt">
                <input type="radio" name={`poll-${id}-${i}`} checked={ans[i] === a} onChange={() => setAns((x) => x.map((y, k) => (k === i ? a : y)))} />
                {t(`polls.${a}`)}
              </label>
            ))}
          </span>
        </div>
      ))}
      <div className="mk-poll-actions">
        <button
          type="button"
          className="btn btn-primary"
          disabled={sent || ans.some((a) => !a)}
          onClick={async () => {
            try {
              await polls.answer(id, ans);
              setSent(true);
            } catch (e) {
              setErr(String(e));
            }
          }}
        >
          {answered ? t("polls.update") : t("polls.sendAnswers")}
        </button>
        {sent && <span className="mk-muted">{t("polls.answerSent")}</span>}
        {err && <span className="mk-c-error">{err}</span>}
      </div>
    </div>
  );
}
