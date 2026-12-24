/**
 * The tag set under a doc's title. The page brings one plain text field
 * (`name="tags"`, words split by spaces) that works without JavaScript;
 * this turns it into chips, each a link to the docs with that tag and a
 * button that takes it off, plus a field to add one. Completion comes
 * from the page's datalist of the tags in use. The plain field stays in
 * the form, hidden and kept in step, so the form still says what is
 * saved. The server checks every tag again.
 */

/** A tag as the server keeps it, or null: the same rule as ainki-core. */
export function tagOf(word: string): string | null {
  const t = word.trim().replace(/^#+/, "").replace(/\/+$/, "");
  if (!t || !/^[\p{L}\p{N}_\-/]+$/u.test(t) || /^[0-9]+$/.test(t)) return null;
  return t.toLowerCase();
}

export function tagSet(field: HTMLInputElement, changed: () => void): void {
  const host = field.parentElement;
  if (!host) return;
  let tags = [...new Set(field.value.split(/[\s,]+/).map(tagOf).filter((t): t is string => t !== null))].sort();

  const list = document.createElement("ul");
  list.className = "tag-chips";
  const add = document.createElement("input");
  add.type = "text";
  add.className = "tag-add";
  add.placeholder = "Add a tag";
  add.setAttribute("aria-label", "Add a tag");
  add.autocomplete = "off";
  add.spellcheck = false;
  add.setAttribute("autocapitalize", "none");
  const options = field.getAttribute("list");
  if (options) add.setAttribute("list", options);
  field.hidden = true;
  field.removeAttribute("list");
  host.append(list, add);

  const show = (): void => {
    list.replaceChildren(...tags.map((t) => {
      const li = document.createElement("li");
      const a = document.createElement("a");
      a.className = "tag";
      a.href = `/docs?tag=${encodeURIComponent(t)}`;
      a.textContent = t;
      const x = document.createElement("button");
      x.type = "button";
      x.className = "tag-off";
      x.setAttribute("aria-label", `Remove the tag ${t}`);
      x.textContent = "×";
      x.addEventListener("click", () => {
        set(tags.filter((o) => o !== t));
        add.focus();
      });
      li.append(a, x);
      return li;
    }));
  };
  const set = (next: string[]): void => {
    tags = [...new Set(next)].sort();
    field.value = tags.join(" ");
    show();
    changed();
  };
  /** Adds what was typed; a word that isn't a tag stays, marked. */
  const commit = (): boolean => {
    const words = add.value.split(/[\s,]+/).filter((w) => w.trim());
    if (words.length === 0) return false;
    const good = words.map(tagOf);
    if (good.some((t) => t === null)) {
      add.classList.add("bad");
      return true;
    }
    add.value = "";
    add.classList.remove("bad");
    set([...tags, ...good as string[]]);
    return true;
  };

  add.addEventListener("keydown", (e) => {
    if (e.key === "Enter" || e.key === "," || (e.key === " " && add.value.trim())) {
      e.preventDefault();
      commit();
    } else if (e.key === "Backspace" && add.value === "" && tags.length > 0) {
      e.preventDefault();
      set(tags.slice(0, -1));
    } else if (e.key === "Escape") {
      add.value = "";
      add.classList.remove("bad");
      add.blur();
    }
  });
  add.addEventListener("input", () => {
    add.classList.remove("bad");
    // A pick from the list comes as one change: take it at once.
    if (options && [...document.querySelectorAll<HTMLOptionElement>(`#${CSS.escape(options)} option`)].some((o) => o.value === add.value)) commit();
  });
  add.addEventListener("blur", () => void commit());
  show();
}
