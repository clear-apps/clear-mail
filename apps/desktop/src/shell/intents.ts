// Cross-app requests: Contacts → "Email" opens compose in Mail, "Meet" opens a new meeting in Calendar,
// a task's source email opens that message in Mail.
import type { Address } from "../mail/api";

export type Intent =
  | { kind: "compose"; to: Address[] }
  | { kind: "meet"; attendees: Address[]; title?: string; /** unix seconds */ start?: number; minutes?: number }
  | { kind: "open-message"; id: number };

let pending: Intent | null = null;

export function request(i: Intent) {
  pending = i;
  window.dispatchEvent(new CustomEvent("clear:intent", { detail: i.kind }));
}

/** Take a pending intent of this kind (once). */
export function take<K extends Intent["kind"]>(kind: K): Extract<Intent, { kind: K }> | null {
  if (pending?.kind !== kind) return null;
  const i = pending as Extract<Intent, { kind: K }>;
  pending = null;
  return i;
}

export function onIntent(cb: (kind: Intent["kind"]) => void): () => void {
  const h = (e: Event) => cb((e as CustomEvent).detail);
  window.addEventListener("clear:intent", h);
  return () => window.removeEventListener("clear:intent", h);
}
