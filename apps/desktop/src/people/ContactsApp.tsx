import { useCallback, useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { open, save } from "@tauri-apps/plugin-dialog";
import { openUrl } from "@tauri-apps/plugin-opener";
import { live, type MessageSummary } from "../mail/api";
import { initials, listTime } from "../mail/format";
import { request } from "../shell/intents";
import { directory, type DirectoryConfig } from "./directory";
import { cardName, emptyCard, onChanged, people, type AddressBook, type ContactCard, type ContactItem, type DuplicateGroup, type Typed } from "./api";
import "./people.css";

type Group = { kind: "all" } | { kind: "favorites" } | { kind: "book"; id: number } | { kind: "duplicates" } | { kind: "directory" };

function TypedRows({ label, items, onChange, kinds, type }: { label: string; items: Typed[]; onChange: (v: Typed[]) => void; kinds: string[]; type: string }) {
  const { t } = useTranslation();
  return (
    <div className="field">
      <label>{label}</label>
      {items.map((it, i) => (
        <div key={i} className="pk-typed">
          <select className="input" value={it.kind} onChange={(e) => onChange(items.map((x, j) => (j === i ? { ...x, kind: e.target.value } : x)))} aria-label={`${label} type`}>
            {kinds.map((k) => (
              <option key={k} value={k}>
                {t(`contacts.kind.${k}`)}
              </option>
            ))}
          </select>
          <input className="input" type={type} value={it.value} onChange={(e) => onChange(items.map((x, j) => (j === i ? { ...x, value: e.target.value } : x)))} aria-label={label} />
          <button type="button" className="mk-icon" onClick={() => onChange(items.filter((_, j) => j !== i))} aria-label="remove">
            <i className="ph ph-x" />
          </button>
        </div>
      ))}
      <button type="button" className="mk-link pk-add" onClick={() => onChange([...items, { kind: kinds[0], value: "" }])}>
        <i className="ph ph-plus" /> {t("contacts.add", { what: label.toLowerCase() })}
      </button>
    </div>
  );
}

/** Distribution list (vCard KIND:group): a name and the addresses it expands to. */
function ListFields({ card, setCard }: { card: ContactCard; setCard: (c: ContactCard) => void }) {
  const { t } = useTranslation();
  const [text, setText] = useState(card.members.join("\n"));
  return (
    <>
      <div className="field">
        <label htmlFor="ce-list">{t("contacts.list.name")}</label>
        <input id="ce-list" className="input" autoFocus value={card.displayName} onChange={(e) => setCard({ ...card, displayName: e.target.value })} />
      </div>
      <div className="field">
        <label htmlFor="ce-members">{t("contacts.list.members")}</label>
        <textarea
          id="ce-members"
          className="input pk-members-input"
          placeholder={t("contacts.list.membersPh")}
          value={text}
          onChange={(e) => {
            setText(e.target.value);
            const members = e.target.value
              .split(/[\n,;]/)
              .map((x) => x.trim().replace(/^.*<([^>]+)>$/, "$1"))
              .filter((x) => /^[^\s@]+@[^\s@]+$/.test(x));
            setCard({ ...card, members: [...new Set(members.map((m) => m.toLowerCase()))] });
          }}
        />
        <span className="mk-help">{t("contacts.list.count", { count: card.members.length })}</span>
      </div>
    </>
  );
}

function ContactEditor({ books, initial, asList, onClose, onSaved }: { books: AddressBook[]; initial: ContactItem | null; asList?: boolean; onClose: () => void; onSaved: (id: number) => void }) {
  const { t } = useTranslation();
  const writable = books.filter((b) => !b.readOnly);
  const [card, setCard] = useState<ContactCard>(
    initial?.card ?? (asList ? { ...emptyCard(), isGroup: true } : { ...emptyCard(), emails: [{ kind: "work", value: "" }], phones: [{ kind: "mobile", value: "" }] }),
  );
  const [book, setBook] = useState(initial?.bookId ?? writable[0]?.id ?? null);
  const [err, setErr] = useState<string | null>(null);
  const f = (k: keyof ContactCard) => (e: { target: { value: string } }) => setCard({ ...card, [k]: e.target.value });
  return (
    <div className="dialog-backdrop mk-setup-backdrop" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div className="pk-editor" role="dialog">
        <div className="mk-setup-head">
          <div className="mk-setup-title">{card.isGroup ? (initial ? t("contacts.list.edit") : t("contacts.list.new")) : initial ? t("contacts.edit") : t("contacts.new")}</div>
          <button type="button" className="mk-icon" onClick={onClose} aria-label={t("common.close")}>
            <i className="ph ph-x" />
          </button>
        </div>
        {card.isGroup ? (
          <ListFields card={card} setCard={setCard} />
        ) : (
        <>
        <div className="mk-setup-grid2">
          <div className="field">
            <label htmlFor="ce-first">{t("contacts.f.first")}</label>
            <input id="ce-first" className="input" autoFocus value={card.firstName} onChange={f("firstName")} />
          </div>
          <div className="field">
            <label htmlFor="ce-last">{t("contacts.f.last")}</label>
            <input id="ce-last" className="input" value={card.lastName} onChange={f("lastName")} />
          </div>
          <div className="field">
            <label htmlFor="ce-co">{t("contacts.f.company")}</label>
            <input id="ce-co" className="input" value={card.company} onChange={f("company")} />
          </div>
          <div className="field">
            <label htmlFor="ce-title">{t("contacts.f.title")}</label>
            <input id="ce-title" className="input" value={card.title} onChange={f("title")} />
          </div>
        </div>
        <TypedRows label={t("contacts.f.email")} items={card.emails} onChange={(emails) => setCard({ ...card, emails })} kinds={["work", "home", "other"]} type="email" />
        <TypedRows label={t("contacts.f.phone")} items={card.phones} onChange={(phones) => setCard({ ...card, phones })} kinds={["mobile", "work", "home", "fax", "other"]} type="tel" />
        <div className="mk-setup-grid2">
          <div className="field">
            <label htmlFor="ce-dept">{t("contacts.f.department")}</label>
            <input id="ce-dept" className="input" value={card.department} onChange={f("department")} />
          </div>
          <div className="field">
            <label htmlFor="ce-bday">{t("contacts.f.birthday")}</label>
            <input id="ce-bday" className="input" type="date" value={card.birthday.length === 8 ? `${card.birthday.slice(0, 4)}-${card.birthday.slice(4, 6)}-${card.birthday.slice(6)}` : card.birthday} onChange={f("birthday")} />
          </div>
        </div>
        <div className="field">
          <label htmlFor="ce-adr">{t("contacts.f.address")}</label>
          <input id="ce-adr" className="input" value={card.address} onChange={f("address")} />
        </div>
        <div className="field">
          <label htmlFor="ce-notes">{t("contacts.f.notes")}</label>
          <textarea id="ce-notes" className="input" value={card.notes} onChange={f("notes")} />
        </div>
        </>
        )}
        {!initial && writable.length > 1 && (
          <div className="field">
            <label htmlFor="ce-book">{t("contacts.saveIn")}</label>
            <select id="ce-book" className="input" value={book ?? ""} onChange={(e) => setBook(Number(e.target.value))}>
              {writable.map((b) => (
                <option key={b.id} value={b.id}>
                  {b.name}
                </option>
              ))}
            </select>
          </div>
        )}
        {err && <div className="mk-c-error">{err}</div>}
        <div className="dialog-actions">
          <button type="button" className="btn btn-secondary" onClick={onClose}>
            {t("common.cancel")}
          </button>
          <button
            type="button"
            className="btn btn-primary"
            onClick={async () => {
              const clean = { ...card, emails: card.emails.filter((e) => e.value.trim()), phones: card.phones.filter((p) => p.value.trim()), birthday: card.birthday.replace(/-/g, "") };
              if (!cardName(clean)) return setErr(t("contacts.needName"));
              if (clean.isGroup && !clean.members.length) return setErr(t("contacts.list.needMembers"));
              try {
                onSaved(await people.save(initial ? null : book, initial?.id ?? null, clean));
              } catch (e) {
                setErr(String(e));
              }
            }}
          >
            {t("contacts.save")}
          </button>
        </div>
      </div>
    </div>
  );
}

/** Clear Contacts (design 5e). */
export function ContactsApp() {
  const { t } = useTranslation();
  const [books, setBooks] = useState<AddressBook[]>([]);
  const [group, setGroup] = useState<Group>({ kind: "all" });
  const [q, setQ] = useState("");
  const [list, setList] = useState<ContactItem[]>([]);
  const [sel, setSel] = useState<number | null>(null);
  const [history, setHistory] = useState<MessageSummary[]>([]);
  const [dups, setDups] = useState<DuplicateGroup[]>([]);
  const [editing, setEditing] = useState<ContactItem | null | "new" | "newList">(null);
  const [dirCfg, setDirCfg] = useState<DirectoryConfig | null>(null);
  useEffect(() => void directory.get().then(setDirCfg).catch(() => undefined), []);
  const [toast, setToast] = useState<string | null>(null);
  const [confirmDelete, setConfirmDelete] = useState(false);

  const load = useCallback(async () => {
    const [b, d] = await Promise.all([people.books(), people.duplicates()]);
    setBooks(b);
    setDups(d);
    if (group.kind === "duplicates") return setList([]);
    // Company directory: live LDAP search (read-only entries, negative ids).
    if (group.kind === "directory") {
      const found = await directory.search(q).catch(() => []);
      return setList(found.map((card, i) => ({ id: -(i + 1), bookId: -1, favorite: false, card })));
    }
    setList(await people.list(group.kind === "book" ? group.id : null, q, group.kind === "favorites"));
  }, [group, q]);

  useEffect(() => void load(), [load]);
  useEffect(() => onChanged("contacts", () => void load()), [load]);
  const current = list.find((c) => c.id === sel) ?? (sel == null ? list[0] : undefined);
  useEffect(() => {
    setConfirmDelete(false);
    if (!current || current.id < 0) return setHistory([]);
    void people.history(current.id).then(setHistory);
  }, [current?.id]); // eslint-disable-line react-hooks/exhaustive-deps

  const say = (m: string) => {
    setToast(m);
    window.setTimeout(() => setToast(null), 3500);
  };

  const az = useMemo(() => {
    const m = new Map<string, ContactItem[]>();
    for (const c of list) {
      const l = (cardName(c.card)[0] ?? "#").toLocaleUpperCase("en-GB");
      const k = /\p{L}/u.test(l) ? l : "#";
      m.set(k, [...(m.get(k) ?? []), c]);
    }
    return [...m.entries()];
  }, [list]);
  const total = books.reduce((s, b) => s + b.count, 0);

  const groups: [Group, string, string, number | string][] = [
    [{ kind: "all" }, "ph-users", t("contacts.all"), total],
    [{ kind: "favorites" }, "ph-star", t("contacts.favorites"), ""],
    ...books.map((b) => [{ kind: "book", id: b.id } as Group, b.shared || b.readOnly ? "ph-buildings" : b.kind === "carddav" ? "ph-address-book-tabs" : "ph-address-book", b.name, b.count] as [Group, string, string, number]),
    ...(dirCfg?.enabled ? [[{ kind: "directory" } as Group, "ph-buildings", dirCfg.name || t("contacts.directory"), ""] as [Group, string, string, string]] : []),
    ...(dups.length ? [[{ kind: "duplicates" } as Group, "ph-git-merge", t("contacts.duplicates"), dups.length] as [Group, string, string, number]] : []),
  ];
  const same = (a: Group, b: Group) => a.kind === b.kind && (a.kind !== "book" || (b.kind === "book" && a.id === b.id));

  const c = current?.card;
  const book = books.find((b) => b.id === current?.bookId);
  const fields: [string, string][] = c
    ? ([
        ...c.emails.map((e) => [t(`contacts.kind.${e.kind}`, { defaultValue: e.kind }) + " · " + t("contacts.f.email").toLowerCase(), e.value]),
        ...c.phones.map((p) => [t(`contacts.kind.${p.kind}`, { defaultValue: p.kind }), p.value]),
        ...(c.isGroup ? [[t("contacts.list.members"), c.members.join(", ")]] : []),
        [t("contacts.f.department"), c.department],
        [t("contacts.f.address"), c.address],
        [t("contacts.f.birthday"), c.birthday.length === 8 ? `${c.birthday.slice(6)}.${c.birthday.slice(4, 6)}.${c.birthday.slice(0, 4)}` : c.birthday],
        [t("contacts.f.website"), c.website],
        [t("contacts.f.notes"), c.notes],
      ].filter(([, v]) => v) as [string, string][])
    : [];

  return (
    <div className="pk-app">
      <div className="pk-groups">
        <button type="button" className="mk-new" onClick={() => setEditing("new")}>
          <i className="ph ph-user-plus" />
          {t("contacts.new")}
        </button>
        <button type="button" className="mk-folder pk-new-list" onClick={() => setEditing("newList")}>
          <i className="ph ph-users-three" />
          <span className="mk-folder-name">{t("contacts.list.new")}</span>
        </button>
        {groups.map(([g, icon, name, n]) => (
          <button
            key={JSON.stringify(g)}
            type="button"
            className="mk-folder"
            aria-current={same(g, group) ? "page" : undefined}
            onClick={() => {
              setGroup(g);
              setSel(null);
            }}
          >
            <i className={`ph ${icon}`} />
            <span className="mk-folder-name">{name}</span>
            <span className="mk-folder-count">{n}</span>
          </button>
        ))}
        <div className="pk-io">
          <button
            type="button"
            className="mk-link"
            onClick={async () => {
              if (!live) return;
              const p = await open({ filters: [{ name: "vCard / CSV", extensions: ["vcf", "csv"] }] });
              if (typeof p === "string") say(t("contacts.imported", { n: await people.importFile(group.kind === "book" ? group.id : null, p) }));
            }}
          >
            <i className="ph ph-download-simple" /> {t("contacts.import")}
          </button>
          <button
            type="button"
            className="mk-link"
            onClick={async () => {
              if (!live) return;
              const p = await save({ defaultPath: "contacts.vcf", filters: [{ name: "vCard", extensions: ["vcf"] }, { name: "CSV (Outlook, Excel)", extensions: ["csv"] }] });
              if (p) {
                await people.exportFile(group.kind === "book" ? group.id : null, p);
                say(t("contacts.exported"));
              }
            }}
          >
            <i className="ph ph-upload-simple" /> {t("contacts.export")}
          </button>
        </div>
      </div>

      {group.kind === "duplicates" ? (
        <div className="pk-dups">
          <h2 className="rk-settings-h">{t("contacts.duplicates")}</h2>
          <p className="rk-settings-intro">{t("contacts.dupIntro")}</p>
          {dups.map((d) => (
            <div key={d.key} className="pk-dup">
              <i className="ph ph-users-three" />
              <div className="pk-dup-main">
                <div>{d.names.join(" · ")}</div>
                <div className="mk-muted">{d.key.replace(/^name:/, "")}</div>
              </div>
              <button
                type="button"
                className="btn btn-secondary"
                onClick={async () => {
                  await people.merge(d.ids);
                  say(t("contacts.merged"));
                  void load();
                }}
              >
                <i className="ph ph-git-merge" />
                {t("contacts.merge")}
              </button>
            </div>
          ))}
          {dups.length === 0 && <div className="mk-empty">{t("contacts.noDups")}</div>}
        </div>
      ) : (
        <>
          <div className="pk-list">
            <div className="pk-search">
              <i className="ph ph-magnifying-glass" />
              <input value={q} onChange={(e) => setQ(e.target.value)} placeholder={t("contacts.search", { n: total.toLocaleString("en-GB") })} aria-label={t("contacts.searchLabel")} />
            </div>
            <div className="pk-list-scroll">
              {az.map(([letter, ps]) => (
                <div key={letter}>
                  <div className="pk-letter">{letter}</div>
                  {ps.map((p) => (
                    <button key={p.id} type="button" className="pk-row" aria-selected={p.id === current?.id} onClick={() => setSel(p.id)}>
                      <span className="mk-avatar">{initials({ name: cardName(p.card), email: p.card.emails[0]?.value ?? "" })}</span>
                      <span className="pk-row-main">
                        <span className="pk-row-name">
                          {cardName(p.card)}
                          {p.favorite && <i className="ph-fill ph-star pk-fav" />}
                        </span>
                        <span className="pk-row-sub">{[p.card.title, p.card.company].filter(Boolean).join(" · ") || p.card.emails[0]?.value}</span>
                      </span>
                    </button>
                  ))}
                </div>
              ))}
              {list.length === 0 && <div className="mk-empty">{q ? t("contacts.noMatch") : t("contacts.empty")}</div>}
            </div>
          </div>

          <div className="pk-detail">
            {c && current ? (
              <>
                <div className="pk-head">
                  <span className="pk-avatar">{initials({ name: cardName(c), email: c.emails[0]?.value ?? "" })}</span>
                  <div className="pk-head-main">
                    <div className="pk-name">{cardName(c)}</div>
                    <div className="pk-sub">{[c.title, c.company].filter(Boolean).join(" · ")}</div>
                    <div className="mk-tags">
                      {book && <span className="tag tag-accent">{book.name}</span>}
                      {current.favorite && <span className="tag tag-neutral">{t("contacts.favorite")}</span>}
                      {c.groups.map((g) => (
                        <span key={g} className="tag tag-neutral">
                          {g}
                        </span>
                      ))}
                    </div>
                  </div>
                  <div className="pk-actions">
                    <button
                      type="button"
                      className="btn btn-secondary"
                      disabled={!c.emails.length && !c.members.length}
                      onClick={() =>
                        request({ kind: "compose", to: c.isGroup ? c.members.map((m) => ({ name: "", email: m })) : [{ name: cardName(c), email: c.emails[0].value }] })
                      }
                    >
                      <i className="ph ph-envelope-simple" />
                      {t("contacts.email")}
                    </button>
                    <button type="button" className="btn btn-secondary" disabled={!c.emails.length} onClick={() => request({ kind: "meet", attendees: [{ name: cardName(c), email: c.emails[0].value }] })}>
                      <i className="ph ph-calendar-plus" />
                      {t("contacts.meet")}
                    </button>
                    <button
                      type="button"
                      className="btn btn-secondary"
                      disabled={!c.phones.length}
                      onClick={() => {
                        const url = `tel:${c.phones[0].value.replace(/\s/g, "")}`;
                        if (live) void openUrl(url);
                        else window.open(url);
                      }}
                    >
                      <i className="ph ph-phone" />
                      {t("contacts.call")}
                    </button>
                  </div>
                </div>
                <div className="pk-cols">
                  <div className="pk-fields">
                    {fields.map(([k, v], i) => (
                      <div key={i} className="pk-field">
                        <span className="pk-k">{k}</span>
                        <span className="pk-v">{v}</span>
                      </div>
                    ))}
                    {fields.length === 0 && <div className="mk-muted">{t("contacts.noDetails")}</div>}
                  </div>
                  <div className="pk-history">
                    <div className="rk-label">{t("contacts.recentWith", { name: c.firstName || cardName(c) })}</div>
                    {history.map((m) => (
                      <button key={m.id} type="button" className="pk-hist-row" onClick={() => request({ kind: "open-message", id: m.id })}>
                        <i className={`ph ${m.hasInvite ? "ph-calendar-blank" : m.hasAttachments ? "ph-paperclip" : "ph-envelope-simple"}`} />
                        <span className="pk-hist-t">{m.subject || t("mail.noSubject")}</span>
                        <span className="mk-muted">{listTime(m.date, t)}</span>
                      </button>
                    ))}
                    {history.length === 0 && <div className="mk-muted pk-hist-empty">{t("contacts.noHistory")}</div>}
                  </div>
                </div>
                <div className="pk-foot">
                  {current.id < 0 && (
                    <button
                      type="button"
                      className="btn btn-secondary"
                      onClick={async () => {
                        const target = books.find((b) => !b.readOnly);
                        await people.save(target?.id ?? null, null, { ...c, uid: "" });
                        say(t("contacts.addedFromDirectory", { name: cardName(c) }));
                      }}
                    >
                      <i className="ph ph-user-plus" />
                      {t("contacts.addToContacts")}
                    </button>
                  )}
                  {current.id >= 0 && !book?.readOnly && (
                    <>
                      <button type="button" className="btn btn-secondary" onClick={() => setEditing(current)}>
                        <i className="ph ph-pencil-simple" />
                        {t("contacts.edit")}
                      </button>
                      <button type="button" className="btn btn-ghost" onClick={() => void people.favorite(current.id, !current.favorite).then(load)}>
                        <i className={`ph${current.favorite ? "-fill" : ""} ph-star`} />
                        {current.favorite ? t("contacts.unfavorite") : t("contacts.makeFavorite")}
                      </button>
                      {confirmDelete ? (
                        <button
                          type="button"
                          className="btn btn-primary mk-danger"
                          onClick={async () => {
                            await people.remove(current.id);
                            setSel(null);
                            void load();
                          }}
                        >
                          {t("contacts.confirmDelete")}
                        </button>
                      ) : (
                        <button type="button" className="btn btn-ghost mk-danger" onClick={() => setConfirmDelete(true)}>
                          {t("contacts.delete")}
                        </button>
                      )}
                    </>
                  )}
                  <span className="pk-sync">
                    <i className="ph ph-arrows-clockwise" />
                    {current.id < 0 ? t("contacts.fromDirectory") : book?.kind === "carddav" ? t("contacts.syncedDav") : t("contacts.local")}
                    {dups.length > 0 && (
                      <button type="button" className="mk-link" onClick={() => setGroup({ kind: "duplicates" })}>
                        · {t("contacts.mergeSuggested", { n: dups.length })}
                      </button>
                    )}
                  </span>
                </div>
              </>
            ) : (
              <div className="mk-reading-empty mk-reading">
                <i className="ph ph-address-book" />
                <span>{t("contacts.select")}</span>
              </div>
            )}
          </div>
        </>
      )}

      {editing && (
        <ContactEditor
          books={books}
          initial={editing === "new" || editing === "newList" ? null : editing}
          asList={editing === "newList"}
          onClose={() => setEditing(null)}
          onSaved={(id) => {
            setEditing(null);
            setSel(id);
            void load();
          }}
        />
      )}
      {toast && (
        <div className="mk-toast" role="status">
          {toast}
        </div>
      )}
      {!live && <div className="mk-demo-badge">{t("mail.demo")}</div>}
    </div>
  );
}
