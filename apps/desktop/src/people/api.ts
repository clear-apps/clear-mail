import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { live, type MessageSummary } from "../mail/api";
import { peopleDemo } from "./demo";

export interface Typed { kind: string; value: string }
export interface ContactCard {
  uid: string;
  displayName: string;
  firstName: string;
  lastName: string;
  emails: Typed[];
  phones: Typed[];
  company: string;
  department: string;
  title: string;
  address: string;
  birthday: string;
  notes: string;
  website: string;
  groups: string[];
  members: string[];
  isGroup: boolean;
}
export interface ContactItem { id: number; bookId: number; favorite: boolean; card: ContactCard }
export interface AddressBook { id: number; accountId: string | null; name: string; kind: "local" | "carddav"; shared: boolean; readOnly: boolean; count: number }
export interface DuplicateGroup { key: string; ids: number[]; names: string[] }
export interface Step { title: string; done: boolean }
export interface Task {
  id: number;
  listId: number;
  uid: string;
  title: string;
  notes: string;
  due: number | null;
  reminder: number | null;
  important: boolean;
  completed: number | null;
  myDay: string | null;
  steps: Step[];
  sourceMessage: number | null;
  sourceSubject: string;
  sourceFrom: string;
  created: number;
}
export interface TaskList {
  id: number;
  name: string;
  color: string;
  sharedWith: string;
  open: number;
  /** "caldav": a VTODO collection on the user's server; "graph": Microsoft To Do (optional connector). */
  kind: "local" | "caldav" | "graph";
  accountId: string | null;
  readOnly: boolean;
}

function call<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  return live ? invoke<T>(cmd, args) : (peopleDemo(cmd, args) as Promise<T>);
}

export const people = {
  books: () => call<AddressBook[]>("ppl_books"),
  list: (book: number | null, query: string, favorites: boolean) => call<ContactItem[]>("ppl_list", { book, query, favorites }),
  history: (id: number) => call<MessageSummary[]>("ppl_history", { id }),
  save: (book: number | null, id: number | null, card: ContactCard) => call<number>("ppl_save", { book, id, card }),
  remove: (id: number) => call<void>("ppl_delete", { id }),
  favorite: (id: number, value: boolean) => call<void>("ppl_favorite", { id, value }),
  importFile: (book: number | null, path: string) => call<number>("ppl_import", { book, path }),
  exportFile: (book: number | null, path: string) => call<void>("ppl_export", { book, path }),
  duplicates: () => call<DuplicateGroup[]>("ppl_duplicates"),
  merge: (ids: number[]) => call<number>("ppl_merge", { ids }),
  sync: () => call<void>("ppl_sync"),
};

export const tasks = {
  lists: () => call<TaskList[]>("task_lists"),
  addList: (name: string) => call<number>("task_list_add", { name }),
  renameList: (id: number, name: string) => call<void>("task_list_rename", { id, name }),
  deleteList: (id: number) => call<void>("task_list_delete", { id }),
  items: (view: string) => call<Task[]>("task_items", { view }),
  quickAdd: (view: string, text: string) => call<number>("task_quick_add", { view, text }),
  save: (task: Task) => call<number>("task_save", { task }),
  remove: (id: number) => call<void>("task_delete", { id }),
  fromMessage: (messageId: number) => call<number>("task_from_message", { messageId }),
  exportFile: (view: string, path: string) => call<void>("task_export", { view, path }),
};

export function onChanged(kind: "contacts" | "tasks", cb: () => void): () => void {
  if (!live) return () => {};
  let off: (() => void) | undefined;
  let cancelled = false;
  void listen<{ kind: string }>("mail:changed", (e) => e.payload.kind === kind && cb()).then((u) => (cancelled ? u() : (off = u)));
  return () => {
    cancelled = true;
    off?.();
  };
}

export { emptyCard, cardName } from "./card";
