import { useState } from "react";
import { useTranslation } from "react-i18next";
import type { Account, Folder } from "./api";
import { DRAG_TYPE } from "./MessageList";
import { NewSearchFolder, type SearchFolder } from "./steps";

export type FolderKey =
  | { kind: "folder"; id: number }
  | { kind: "flagged" }
  | { kind: "outbox" }
  | { kind: "search"; query: string }
  | { kind: "searchFolder"; id: string; name: string };

const ROLE_ICON: Record<string, string> = {
  inbox: "ph-tray",
  flagged: "ph-star",
  drafts: "ph-file-dashed",
  sent: "ph-paper-plane-tilt",
  archive: "ph-archive",
  junk: "ph-warning-octagon",
  trash: "ph-trash",
  all: "ph-stack",
};

/** 214px folder pane (Mail 1a): New message, folders with counts, per-account groups, drop targets. */
export function FolderPane({
  accounts,
  folders,
  flaggedCount,
  outboxCount,
  outboxFailed,
  current,
  onSelect,
  onCompose,
  onAddAccount,
  onDrop,
  searchFolders,
  searchQuery,
  onSaveSearchFolders,
}: {
  accounts: Account[];
  folders: Folder[];
  flaggedCount: number;
  outboxCount: number;
  outboxFailed: boolean;
  current: FolderKey;
  onSelect: (k: FolderKey) => void;
  onCompose: () => void;
  onAddAccount: () => void;
  onDrop: (folder: Folder, ids: number[], accountId: string) => void;
  searchFolders: SearchFolder[];
  /** The search in progress, offered as the new search folder's query. */
  searchQuery: string;
  onSaveSearchFolders: (list: SearchFolder[]) => void;
}) {
  const { t } = useTranslation();
  const [collapsed, setCollapsed] = useState<Record<string, boolean>>({});
  const [over, setOver] = useState<number | null>(null);
  const [addingSf, setAddingSf] = useState(false);
  const multi = accounts.length > 1;
  const isCur = (k: FolderKey) =>
    k.kind === "searchFolder"
      ? current.kind === "searchFolder" && current.id === k.id
      : (k.kind !== "folder" && k.kind === current.kind) || (k.kind === "folder" && current.kind === "folder" && k.id === current.id);

  const label = (f: Folder) => (f.role ? t(`mail.folders.${f.role}`, { defaultValue: f.name }) : f.name);

  const row = (key: FolderKey, icon: string, name: string, count: number | string, depth = 0, title?: string, folder?: Folder) => (
    <button
      key={key.kind === "folder" ? key.id : key.kind === "searchFolder" ? `sf-${key.id}` : key.kind}
      type="button"
      className="mk-folder"
      aria-current={isCur(key) ? "page" : undefined}
      data-drop={folder && over === folder.id}
      style={{ paddingLeft: 10 + depth * 14 }}
      title={title ?? name}
      onClick={() => onSelect(key)}
      onDragOver={(e) => {
        if (!folder || !e.dataTransfer.types.includes(DRAG_TYPE)) return;
        e.preventDefault();
        e.dataTransfer.dropEffect = "move";
        setOver(folder.id);
      }}
      onDragLeave={() => setOver(null)}
      onDrop={(e) => {
        setOver(null);
        if (!folder) return;
        const raw = e.dataTransfer.getData(DRAG_TYPE);
        if (!raw) return;
        e.preventDefault();
        const { ids, accountId } = JSON.parse(raw) as { ids: number[]; accountId: string };
        onDrop(folder, ids, accountId);
      }}
    >
      <i className={`ph ${icon}`} />
      <span className="mk-folder-name">{name}</span>
      <span className="mk-folder-count">{count || ""}</span>
    </button>
  );

  const flaggedRow = () => row({ kind: "flagged" }, "ph-star", t("mail.folders.flagged"), flaggedCount);
  const outboxRow = () =>
    outboxCount > 0 ? (
      <button key="outbox" type="button" className="mk-folder" aria-current={isCur({ kind: "outbox" }) ? "page" : undefined} onClick={() => onSelect({ kind: "outbox" })}>
        <i className={`ph ${outboxFailed ? "ph-warning-circle mk-warn" : "ph-tray-arrow-up"}`} />
        <span className="mk-folder-name">{t("mail.folders.outbox")}</span>
        <span className="mk-folder-count">{outboxCount}</span>
      </button>
    ) : null;

  return (
    <div className="mk-folders">
      <button type="button" className="mk-new" onClick={onCompose}>
        <i className="ph ph-pencil-simple-line" />
        {t("mail.newMessage")}
      </button>
      <div className="mk-folders-scroll">
        {/* Flagged smart folder across accounts (Outlook "Flagged" search folder). One account: right after
            Inbox, as in design 1a. Several accounts: on top, above the per-account groups. */}
        {multi && flaggedRow()}
        {multi && outboxRow()}
        {accounts.map((a) => {
          const fs = folders.filter((f) => f.accountId === a.id && f.role !== "flagged");
          const open = !collapsed[a.id];
          return (
            <div key={a.id} className="mk-account-group">
              {multi && (
                <button type="button" className="mk-section mk-section-btn" onClick={() => setCollapsed((c) => ({ ...c, [a.id]: open }))}>
                  <i className={`ph ${open ? "ph-caret-down" : "ph-caret-right"}`} />
                  {a.protocol === "local" && <i className="ph ph-archive-box" title={t("data.archives.title")} />}
                  <span>{a.email}</span>
                  {a.status === "error" || a.status === "needs-password" ? <i className="ph ph-warning-circle mk-warn" title={a.statusDetail ?? ""} /> : null}
                </button>
              )}
              {open &&
                fs.flatMap((f) => [
                  row(
                    { kind: "folder", id: f.id },
                    ROLE_ICON[f.role] ?? "ph-folder-simple",
                    label(f),
                    f.role === "drafts" ? f.total : f.role === "sent" || f.role === "trash" || f.role === "junk" ? "" : f.unread,
                    f.depth,
                    f.path,
                    f,
                  ),
                  ...(!multi && f.role === "inbox" ? [flaggedRow()] : []),
                  ...(!multi && f.role === "drafts" ? [outboxRow()] : []),
                ])}
            </div>
          );
        })}
        {/* Search folders (Outlook): saved ⌘K queries across every account and archive. */}
        <div className="mk-section mk-sf-head">
          <span>{t("mail.searchFolders.title")}</span>
          <button type="button" className="mk-icon" title={t("mail.searchFolders.add")} onClick={() => setAddingSf(true)}>
            <i className="ph ph-plus" />
          </button>
        </div>
        {searchFolders.map((f) => (
          <div key={f.id} className="mk-sf-row">
            {row({ kind: "searchFolder", id: f.id, name: f.name }, "ph-magnifying-glass", f.name, "", 0, f.query)}
            <button type="button" className="mk-icon mk-sf-del" title={t("mail.searchFolders.remove")} onClick={() => onSaveSearchFolders(searchFolders.filter((x) => x.id !== f.id))}>
              <i className="ph ph-x" />
            </button>
          </div>
        ))}
        {addingSf && (
          <NewSearchFolder
            initialQuery={searchQuery}
            onCancel={() => setAddingSf(false)}
            onSave={(f) => {
              setAddingSf(false);
              onSaveSearchFolders([...searchFolders, f]);
            }}
          />
        )}
        <button type="button" className="mk-folder mk-add-account" onClick={onAddAccount}>
          <i className="ph ph-plus" />
          <span className="mk-folder-name">{t("mail.addAccount")}</span>
        </button>
        <button type="button" className="mk-folder mk-add-account" style={{ marginTop: 0 }} onClick={() => window.dispatchEvent(new CustomEvent("clear-settings", { detail: "data" }))}>
          <i className="ph ph-archive-box" />
          <span className="mk-folder-name">{t("settings.sections.data")}</span>
        </button>
      </div>
    </div>
  );
}
