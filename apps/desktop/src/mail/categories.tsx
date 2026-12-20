import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { invoke } from "@tauri-apps/api/core";
import { live, onMailChanged } from "./api";

export interface Category { name: string; keyword: string; hue: number }

let demoCats: Category[] = [
  { name: "Important", keyword: "Important", hue: 20 },
  { name: "Work", keyword: "Work", hue: 60 },
  { name: "Personal", keyword: "Personal", hue: 145 },
  { name: "To Do", keyword: "To_Do", hue: 190 },
  { name: "Later", keyword: "Later", hue: 250 },
  { name: "Finance", keyword: "Finance", hue: 289 },
];

export const categoriesApi = {
  list: () => (live ? invoke<Category[]>("org_categories") : Promise.resolve(demoCats)),
  save: (list: Category[]) => (live ? invoke<void>("org_save_categories", { list }) : Promise.resolve(void (demoCats = list))),
  set: (ids: number[], name: string, on: boolean) => (live ? invoke<void>("org_set_category", { ids, name, on }) : Promise.resolve()),
};

/** IMAP keyword form of a category name (same rule as the engine: ASCII, diacritics folded). */
export function keywordOf(name: string): string {
  const fold: Record<string, string> = { ă: "a", â: "a", î: "i", ș: "s", ş: "s", ț: "t", ţ: "t", Ă: "A", Â: "A", Î: "I", Ș: "S", Ş: "S", Ț: "T", Ţ: "T" };
  return [...name.trim()].map((c) => fold[c] ?? (/[A-Za-z0-9.-]/.test(c) ? c : "_")).join("");
}

export const catColor = (hue: number) => `oklch(0.72 0.11 ${hue})`;

export function useCategories(): [Category[], () => void] {
  const [list, setList] = useState<Category[]>([]);
  const load = () => void categoriesApi.list().then(setList);
  useEffect(() => {
    load();
    return onMailChanged((k) => k === "messages" && load());
  }, []);
  return [list, load];
}

/** Coloured category chips for a message (keywords → names/colours). */
export function CategoryChips({ keywords, cats, small }: { keywords: string[]; cats: Category[]; small?: boolean }) {
  if (!keywords.length) return null;
  return (
    <>
      {keywords.map((k) => {
        const c = cats.find((x) => x.keyword.toLowerCase() === k.toLowerCase()) ?? { name: k.replace(/_/g, " "), keyword: k, hue: 250 };
        return small ? (
          <span key={k} className="mk-cat-dot" title={c.name} style={{ background: catColor(c.hue) }} />
        ) : (
          <span key={k} className="mk-cat" style={{ background: `color-mix(in srgb, ${catColor(c.hue)} 22%, transparent)`, boxShadow: `inset 0 0 0 1px ${catColor(c.hue)}` }}>
            {c.name}
          </span>
        );
      })}
    </>
  );
}

/** "Categorize" menu: tick categories on/off, or create a new one. */
export function CategorizeMenu({ ids, current, cats, onDone }: { ids: number[]; current: string[]; cats: Category[]; onDone: () => void }) {
  const { t } = useTranslation();
  const [name, setName] = useState("");
  const has = (c: Category) => current.some((k) => k.toLowerCase() === c.keyword.toLowerCase());
  return (
    <div className="mk-menu mk-menu-right mk-later" role="menu" onClick={(e) => e.stopPropagation()}>
      <div className="mk-menu-label">{t("categories.title")}</div>
      {cats.map((c) => (
        <button
          key={c.keyword}
          type="button"
          role="menuitemcheckbox"
          aria-checked={has(c)}
          onClick={async () => {
            await categoriesApi.set(ids, c.name, !has(c));
            onDone();
          }}
        >
          <span className="mk-cat-dot" style={{ background: catColor(c.hue) }} />
          <span>{c.name}</span>
          {has(c) && <i className="ph ph-check mk-sugg-mail" />}
        </button>
      ))}
      <div className="mk-later-custom">
        <input className="input" placeholder={t("categories.new")} value={name} onChange={(e) => setName(e.target.value)} aria-label={t("categories.new")} />
        <button
          type="button"
          className="btn btn-primary"
          disabled={!name.trim()}
          onClick={async () => {
            const hues = [20, 60, 145, 190, 250, 289, 330, 100];
            await categoriesApi.save([...cats, { name: name.trim(), keyword: keywordOf(name), hue: hues[cats.length % hues.length] }]);
            await categoriesApi.set(ids, name.trim(), true);
            setName("");
            onDone();
          }}
        >
          {t("categories.add")}
        </button>
      </div>
    </div>
  );
}

/** Settings › Appearance › Categories: rename, recolour, delete. */
export function CategoriesSettings() {
  const { t } = useTranslation();
  const [cats, reload] = useCategories();
  const [edit, setEdit] = useState<Category[] | null>(null);
  const list = edit ?? cats;
  const hues = [20, 60, 100, 145, 190, 250, 289, 330];
  return (
    <section className="mk-cat-settings">
      <h2 className="rk-settings-h">{t("categories.title")}</h2>
      <p className="rk-settings-intro">{t("categories.intro")}</p>
      {list.map((c, i) => (
        <div key={i} className="mk-cat-row">
          <span className="mk-cat-dot mk-cat-dot-lg" style={{ background: catColor(c.hue) }} />
          <input className="input" value={c.name} onChange={(e) => setEdit(list.map((x, j) => (j === i ? { ...x, name: e.target.value } : x)))} aria-label={t("categories.name")} />
          <div className="ck-swatches">
            {hues.map((h) => (
              <button key={h} type="button" className="ck-swatch" aria-pressed={c.hue === h} style={{ background: catColor(h) }} aria-label={`hue ${h}`} onClick={() => setEdit(list.map((x, j) => (j === i ? { ...x, hue: h } : x)))} />
            ))}
          </div>
          <button type="button" className="mk-icon" aria-label={t("categories.delete")} onClick={() => setEdit(list.filter((_, j) => j !== i))}>
            <i className="ph ph-trash" />
          </button>
        </div>
      ))}
      {edit && (
        <div className="tl-actions">
          <button
            type="button"
            className="btn btn-primary"
            onClick={async () => {
              await categoriesApi.save(edit.map((c) => ({ ...c, keyword: keywordOf(c.name) })));
              setEdit(null);
              reload();
            }}
          >
            {t("settings.accounts.save")}
          </button>
          <button type="button" className="btn btn-ghost" onClick={() => setEdit(null)}>
            {t("common.cancel")}
          </button>
        </div>
      )}
    </section>
  );
}
