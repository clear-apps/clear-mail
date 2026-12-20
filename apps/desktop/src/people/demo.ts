// Design sample data (Mail Screens 5e and 5f) for previewing the UI in a plain browser.
import type { AddressBook, ContactItem, Task, TaskList } from "./api";
import { emptyCard } from "./card";

const P = (id: number, first: string, last: string, email: string, title: string, company = "Example Ltd", fav = false): ContactItem => ({
  id,
  bookId: id < 7 ? 1 : 2,
  favorite: fav,
  card: { ...emptyCard(), uid: `c${id}`, firstName: first, lastName: last, displayName: `${first} ${last}`.trim(), emails: [{ kind: "work", value: email }], phones: [{ kind: "mobile", value: "+40 721 000 00" + id }], company, title, department: title.split(" ")[0] },
});

const contacts: ContactItem[] = [
  P(1, "Dan", "Vasile", "dan.vasile@example.com", "Sales"),
  P(2, "Delta SRL", "· Office", "office@deltasrl.ro", "Client", "Delta SRL"),
  P(3, "Elena", "Dobre", "elena.dobre@example.com", "HR"),
  P(4, "Ioana", "Marin", "ioana.marin@example.com", "Finance Lead", "Example Ltd", true),
  P(5, "Mihai", "Constantin", "mihai.constantin@example.com", "CEO"),
  P(6, "Radu", "Popa", "radu.popa@example.com", "Finance"),
  P(7, "IT", "Helpdesk", "helpdesk@example.com", "Distribution list"),
];
contacts[3].card.address = "Str. Memorandumului 28, Cluj-Napoca";
contacts[3].card.notes = "Cluj office · prefers mornings";

const books: AddressBook[] = [
  { id: 1, accountId: "demo", name: "Contacts", kind: "carddav", shared: false, readOnly: false, count: 6 },
  { id: 2, accountId: "demo", name: "Company directory", kind: "carddav", shared: true, readOnly: true, count: 1278 },
];

const lists: TaskList[] = [
  { id: 1, name: "Q4 close", color: "", sharedWith: "Finance team · 4 people", open: 6, kind: "caldav", accountId: "demo", readOnly: false },
  { id: 2, name: "Office move", color: "", sharedWith: "", open: 11, kind: "local", accountId: null, readOnly: false },
  { id: 3, name: "Delta SRL onboarding", color: "", sharedWith: "", open: 7, kind: "local", accountId: null, readOnly: false },
];
const d = (day: number) => Date.UTC(2026, 10, day) / 1000;
const T = (id: number, title: string, due: number | null, extra: Partial<Task> = {}): Task => ({
  id,
  listId: 1,
  uid: `t${id}`,
  title,
  notes: "",
  due,
  reminder: null,
  important: false,
  completed: null,
  myDay: null,
  steps: [],
  sourceMessage: null,
  sourceSubject: "",
  sourceFrom: "",
  created: d(10),
  ...extra,
});
const items: Task[] = [
  T(1, "Approve Q4 budget transfer", d(19), {
    important: true,
    steps: [
      { title: "Check trade fair invoices", done: true },
      { title: "Agree with Radu on the €14k move", done: true },
      { title: "Reply to Ioana", done: false },
    ],
    sourceMessage: 1,
    sourceSubject: "Q4 budget review — final numbers before Thursday",
    sourceFrom: "Ioana Marin",
    reminder: new Date(2026, 10, 18, 17, 0).getTime() / 1000,
  }),
  T(2, "Update Events tab with trade fair invoices", d(16), { sourceMessage: 2, sourceSubject: "Re: Trade fair costs", sourceFrom: "Radu Popa" }),
  T(3, "Send board pack to Mihai", d(20), { important: true }),
  T(4, "Book Board Room for Monday review", d(13)),
  T(5, "Collect Q3 forecast comments", null),
  T(6, "Archive October expense reports", null, { completed: d(12) }),
];

export async function peopleDemo(cmd: string, args: Record<string, unknown> = {}): Promise<unknown> {
  switch (cmd) {
    case "ppl_books":
      return books;
    case "ppl_list": {
      const q = String(args.query ?? "").toLowerCase();
      return contacts.filter(
        (c) => (!args.book || c.bookId === args.book) && (!args.favorites || c.favorite) && (!q || JSON.stringify(c.card).toLowerCase().includes(q)),
      );
    }
    case "ppl_history":
      return [];
    case "ppl_duplicates":
      return [];
    case "ppl_favorite": {
      const c = contacts.find((x) => x.id === args.id);
      if (c) c.favorite = Boolean(args.value);
      return;
    }
    case "task_lists":
      return lists;
    case "task_items": {
      const v = String(args.view);
      if (v === "important") return items.filter((t) => t.important && !t.completed);
      if (v === "planned") return items.filter((t) => t.due && !t.completed);
      if (v === "myday") return items.slice(0, 4);
      if (v.startsWith("list:")) return items.filter((t) => t.listId === Number(v.slice(5)));
      return items;
    }
    case "task_save": {
      const t = args.task as Task;
      const i = items.findIndex((x) => x.id === t.id);
      if (i >= 0) items[i] = t;
      return t.id;
    }
    default:
      return undefined;
  }
}
