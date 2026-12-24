/**
 * The doc editor. On a doc's page (form#doc-form) it replaces the rendered
 * text and the plain text box with one CodeMirror editor: blocks show
 * rendered until the cursor enters them (preview.ts), `[[` completes
 * titles (complete.ts), Alt+Q makes a line a question, the tags become
 * chips (tagset.ts), and every
 * change is saved on its own
 * a moment later. The text box stays in the form, kept in step, so the
 * form still says what is saved.
 */
import { autocompletion, closeBrackets, closeBracketsKeymap, completionKeymap } from "@codemirror/autocomplete";
import { defaultKeymap, history, historyKeymap, indentWithTab } from "@codemirror/commands";
import { markdownKeymap, markdownLanguage } from "@codemirror/lang-markdown";
import { HighlightStyle, LanguageSupport, syntaxHighlighting } from "@codemirror/language";
import { EditorSelection, EditorState } from "@codemirror/state";
import { EditorView, keymap, placeholder } from "@codemirror/view";
import { tags as t } from "@lezer/highlight";
import init, { Renderer } from "./gen/core.js";
import { type IndexDoc, linkSource } from "./complete.js";
import { livePreview } from "./preview.js";
import { tagSet } from "./tagset.js";

/** Quiet Markdown in the block being written: marks faint, text plain. */
const style = HighlightStyle.define([
  { tag: t.heading1, class: "md-h1" },
  { tag: t.heading2, class: "md-h2" },
  { tag: [t.heading3, t.heading4, t.heading5, t.heading6], class: "md-h3" },
  { tag: t.strong, fontWeight: "600" },
  { tag: t.emphasis, fontStyle: "italic" },
  { tag: t.strikethrough, textDecoration: "line-through" },
  { tag: [t.processingInstruction, t.meta, t.contentSeparator, t.labelName], class: "md-mark" },
  { tag: [t.monospace], class: "md-code" },
  { tag: [t.link, t.url], class: "md-link" },
  { tag: t.quote, class: "md-quote" },
]);

/**
 * The editor's own parts, in the page's tokens. (CodeMirror's styles sit
 * outside style.css's layers and would win there.)
 */
const theme = EditorView.theme({
  "&": { font: "400 18px/1.6 var(--serif)", color: "var(--ink)", maxWidth: "var(--measure)" },
  "&.cm-focused": { outline: "none" },
  ".cm-scroller": { fontFamily: "inherit", lineHeight: "inherit", overflow: "visible" },
  ".cm-content": { padding: "0", caretColor: "var(--ink)" },
  ".cm-line": { padding: "0" },
  ".cm-line.doc-gap": { lineHeight: ".75" },
  // Rendered blocks are HTML, not text: its line breaks are no lines.
  ".doc-block": { whiteSpace: "normal", cursor: "text" },
  ".cm-placeholder": { color: "var(--faint)" },
  "&.cm-focused .cm-cursor": { borderLeftColor: "var(--ink)" },
  ".cm-selectionBackground, &.cm-focused > .cm-scroller > .cm-selectionLayer .cm-selectionBackground": { background: "color-mix(in srgb, var(--accent) 22%, transparent)" },
  ".md-h1": { font: "500 1.45rem/1.25 var(--sans)", letterSpacing: "-.02em" },
  ".md-h2": { font: "500 1.2rem/1.25 var(--sans)", letterSpacing: "-.02em" },
  ".md-h3": { font: "600 1.05rem/1.25 var(--sans)" },
  ".md-mark": { color: "var(--faint)" },
  ".md-code": { fontFamily: "var(--mono)", fontSize: ".85em" },
  ".md-link": { color: "var(--muted)" },
  ".md-quote": { color: "var(--muted)" },
  ".cm-tooltip": { border: "1px solid var(--line)", borderRadius: "var(--r)", background: "var(--bg)", color: "var(--ink)", boxShadow: "0 .5rem 1.5rem rgb(0 0 0 / .12)" },
  ".cm-tooltip.cm-tooltip-autocomplete > ul": { font: "400 14px/1.4 var(--sans)", maxHeight: "16rem" },
  ".cm-tooltip.cm-tooltip-autocomplete > ul > li": { padding: ".35rem .75rem" },
  ".cm-tooltip.cm-tooltip-autocomplete > ul > li[aria-selected]": { background: "var(--soft)", color: "var(--ink)" },
  ".cm-completionDetail": { marginLeft: ".75rem", fontStyle: "normal", color: "var(--muted)", fontSize: "12px" },
  ".cm-completionMatchedText": { textDecoration: "none", color: "var(--accent)" },
});

/** Data the page holds in a JSON script element. */
function data<T>(id: string, fallback: T): T {
  const text = document.getElementById(id)?.textContent;
  if (!text) return fallback;
  try {
    return JSON.parse(text) as T;
  } catch {
    return fallback;
  }
}

/**
 * The line the cursor is on as a question: `> [!question] the line`, then
 * a quoted line under it for the answer, the cursor there. An empty line
 * waits for the question. Alt+Q (Option+Q on a Mac): Ctrl+Q and Ctrl+Shift+Q
 * quit Firefox, Cmd+Q quits any browser on a Mac.
 */
function makeQuestion(view: EditorView): boolean {
  const { state } = view;
  const line = state.doc.lineAt(state.selection.main.head);
  const text = line.text.trim();
  if (text.startsWith(">")) return true;
  const head = `> [!question] ${text}`;
  const insert = text ? `${head}\n> ` : head;
  view.dispatch({
    changes: { from: line.from, to: line.to, insert },
    selection: EditorSelection.cursor(line.from + insert.length),
    scrollIntoView: true,
  });
  return true;
}

/** `[[`selection`]]`, or `[[]]` with the cursor inside. */
function wrapLink(view: EditorView): boolean {
  view.dispatch(view.state.changeByRange((r) => ({
    changes: [{ from: r.from, insert: "[[" }, { from: r.to, insert: "]]" }],
    range: r.empty ? EditorSelection.cursor(r.from + 2) : EditorSelection.range(r.from + 2, r.to + 2),
  })));
  return true;
}

async function start(form: HTMLFormElement): Promise<void> {
  const body = form.elements.namedItem("body");
  const title = form.elements.namedItem("title");
  const status = form.querySelector<HTMLElement>(".doc-status");
  if (!(body instanceof HTMLTextAreaElement) || !(title instanceof HTMLInputElement)) return;
  const self = Number(form.dataset["doc"]);
  const deck = (): number => Number(form.dataset["deck"]);
  // The title holds the namespace's path ("Science::Biology::Cells").
  // Saves while writing send the title as last saved, so a path half typed
  // into it never makes a namespace of its own.
  let savedTitle = title.value;
  const namespaceOf = (t: string): string => t.includes("::") ? t.slice(0, t.lastIndexOf("::")).trim() : "";
  const titleOf = (t: string): string => (t.includes("::") ? t.slice(t.lastIndexOf("::") + 2) : t).trim();

  // The module comes with the same ?v= as this script, cached for good.
  await init({ module_or_path: new URL(`/core.wasm${new URL(import.meta.url).search}`, location.href) });
  const index = data<IndexDoc[]>("doc-index", []);
  const renderer = (): Renderer => new Renderer(JSON.stringify(index), BigInt(deck()), BigInt(self));

  // Saving: one request at a time, the latest text always last.
  let timer: number | undefined;
  let saving = false;
  let again = false;
  const say = (text: string, problem = false): void => {
    if (!status) return;
    status.textContent = text;
    status.classList.toggle("problem", problem);
  };
  const save = async (keepalive = false): Promise<void> => {
    window.clearTimeout(timer);
    timer = undefined;
    if (saving) {
      again = true;
      return;
    }
    saving = true;
    say("Saving…");
    try {
      const sent = new FormData(form);
      sent.set("title", savedTitle);
      const res = await fetch(form.action, {
        method: "POST",
        body: new URLSearchParams(sent as unknown as Record<string, string>),
        headers: { "x-ainki-autosave": "1" },
        keepalive,
      });
      if (res.ok) {
        say("Saved");
        document.title = `${titleOf(savedTitle)} · AiNKI`;
        form.dataset["dirty"] = "";
      } else {
        say(await res.text() || "Couldn't save.", true);
      }
    } catch {
      say("Offline: not saved yet.", true);
    } finally {
      saving = false;
      if (again) {
        again = false;
        void save();
      }
    }
  };
  const soon = (): void => {
    form.dataset["dirty"] = "1";
    window.clearTimeout(timer);
    timer = window.setTimeout(() => void save(), 800);
  };

  // Opened from studying: Esc saves and goes back there.
  const back = form.dataset["back"];
  const leave = (): void => {
    if (!back) return;
    void (form.dataset["dirty"] ? save() : Promise.resolve()).finally(() => location.assign(back));
  };
  if (back) {
    document.addEventListener("keydown", (e) => {
      if (e.key === "Escape" && !e.defaultPrevented && !(e.target instanceof HTMLElement && e.target.closest("input, select, textarea, [contenteditable]"))) leave();
    });
  }

  const make = (): EditorState => EditorState.create({
    doc: body.value,
    extensions: [
      history(),
      closeBrackets(),
      // GitHub-flavored Markdown, without the HTML and code languages
      // markdown() brings: card text never shows raw HTML.
      new LanguageSupport(markdownLanguage),
      syntaxHighlighting(style),
      theme,
      EditorView.lineWrapping,
      EditorView.contentAttributes.of({ "aria-label": "Text", spellcheck: "true", autocapitalize: "sentences" }),
      placeholder("Write here. [[ links a doc, Alt+Q makes a line a question."),
      autocompletion({ override: [linkSource(index, deck, self)], icons: false }),
      keymap.of([
        { key: "Mod-s", preventDefault: true, run: () => { void save(); return true; } },
        { key: "Mod-k", run: wrapLink },
        { key: "Alt-q", preventDefault: true, run: makeQuestion },
        ...markdownKeymap,
        ...closeBracketsKeymap,
        ...completionKeymap,
        // After completion's: Esc closes the list first, then leaves
        // (back to studying, when the doc was opened from there).
        { key: "Escape", run: (v) => { if (back) leave(); else v.contentDOM.blur(); return true; } },
        ...defaultKeymap,
        ...historyKeymap,
        indentWithTab,
      ]),
      livePreview(renderer()),
      EditorView.updateListener.of((u) => {
        if (!u.docChanged) return;
        body.value = u.state.doc.toString();
        soon();
      }),
    ],
  });

  const host = document.createElement("div");
  host.className = "doc-editor";
  form.querySelector(".doc-view")?.before(host);
  const view = new EditorView({ state: make(), parent: host });
  form.classList.add("live");

  // A new title is saved once it is done (Enter or leaving the field). A
  // new namespace path moves the doc, and since links resolve from the
  // namespace, the page comes back from the server.
  title.addEventListener("change", () => {
    const next = title.value.trim();
    if (!next || next === savedTitle) return;
    const moved = namespaceOf(next) !== namespaceOf(savedTitle);
    savedTitle = next;
    void (async () => {
      await save();
      // A save already under way sends this one after it.
      while (saving || again) await new Promise((r) => setTimeout(r, 50));
      if (moved && !status?.classList.contains("problem")) location.replace(location.pathname);
    })();
  });
  title.addEventListener("keydown", (e) => {
    if (e.key === "Enter") {
      e.preventDefault();
      title.blur();
    }
  });
  const tagField = form.elements.namedItem("tags");
  if (tagField instanceof HTMLInputElement) tagSet(tagField, () => void save());
  form.addEventListener("submit", (e) => {
    e.preventDefault();
    void save();
  });
  // Leaving with a change not saved yet: send it on the way out.
  window.addEventListener("pagehide", () => {
    if (form.dataset["dirty"]) void save(true);
  });
  // Opened at a question (after a miss): the cursor at the end of its
  // answer, ready to fix the words.
  const at = Number(form.dataset["at"] ?? NaN);
  if (Number.isInteger(at) && at >= 0 && at <= view.state.doc.length) {
    view.dispatch({ selection: EditorSelection.cursor(at), effects: EditorView.scrollIntoView(at, { y: "center" }) });
    view.focus();
  } else if (form.dataset["new"]) {
    // Just made: the title is ready to type over, once.
    title.focus();
    title.select();
    window.history.replaceState(null, "", location.pathname);
  } else if (!body.value) view.focus();
}

const form = document.querySelector<HTMLFormElement>("form#doc-form");
if (form) void start(form);
