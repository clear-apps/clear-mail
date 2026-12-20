import type { ContactCard } from "./api";

export const emptyCard = (): ContactCard => ({
  uid: "",
  displayName: "",
  firstName: "",
  lastName: "",
  emails: [],
  phones: [],
  company: "",
  department: "",
  title: "",
  address: "",
  birthday: "",
  notes: "",
  website: "",
  groups: [],
  members: [],
  isGroup: false,
});

export function cardName(c: ContactCard): string {
  return c.displayName.trim() || `${c.firstName} ${c.lastName}`.trim() || c.emails[0]?.value || c.company || "";
}
