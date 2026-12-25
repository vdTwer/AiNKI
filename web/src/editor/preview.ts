/**
 * Block live preview: every top-level block of the doc is shown rendered,
 * except the ones the cursor or the selection touches while the editor has
 * the focus; those show their Markdown. Blocks come from ainki-core
 * (`blocks`) and are rendered by it (`Renderer.render`), so what shows is
 * the HTML the server renders, block by block.
 */
import { type EditorState, type Extension, type Range, StateEffect, StateField } from "@codemirror/state";
import { Decoration, type DecorationSet, EditorView, ViewPlugin, WidgetType } from "@codemirror/view";
import { blocks, type Renderer } from "./gen/core.js";

/** A blank line between rendered blocks. */
const gap = Decoration.line({ class: "doc-gap" });

/** The editor got or lost the focus. */
const focusEffect = StateEffect.define<boolean>();

/**
 * Questions folded or unfolded here, by their first line: the state stays
 * while the block is written in and rendered again.
 */
const folds = new Map<string, boolean>();

/** A block, rendered. Clicking it puts the cursor there (see below). */
class BlockWidget extends WidgetType {
  readonly html: string;
  /** The block's first line, which names a question while it folds. */
  readonly head: string;

  constructor(html: string, head: string) {
    super();
    this.html = html;
    this.head = head;
  }

  override eq(other: BlockWidget): boolean {
    return other.html === this.html && other.head === this.head;
  }

  override toDOM(): HTMLElement {
    const div = document.createElement("div");
    div.className = "doc-block doc-text";
    div.dataset["head"] = this.head;
    // Safe: ainki-core escapes raw HTML and keeps links to safe schemes.
    div.innerHTML = this.html;
    const fold = folds.get(this.head);
    const q = div.querySelector("details.doc-q");
    if (fold !== undefined && q instanceof HTMLDetailsElement) q.open = !fold;
    return div;
  }

  override ignoreEvent(): boolean {
    return false;
  }
}

/** Renders the same block text once: blocks rarely change all at once. */
function cached(renderer: Renderer): (text: string) => string {
  let cache = new Map<string, string>();
  return (text) => {
    const hit = cache.get(text);
    if (hit !== undefined) return hit;
    const html = renderer.render(text);
    if (cache.size > 500) cache = new Map();
    cache.set(text, html);
    return html;
  };
}

interface Preview {
  focused: boolean;
  decorations: DecorationSet;
}

export function livePreview(renderer: Renderer): Extension {
  const render = cached(renderer);
  const build = (state: EditorState, focused: boolean): DecorationSet => {
    const doc = state.doc.toString();
    const at = blocks(doc);
    const found: Range<Decoration>[] = [];
    const touches = (from: number, to: number): boolean =>
      focused && state.selection.ranges.some((r) => r.from <= to && r.to >= from);
    let gapFrom = 0;
    const gaps = (upTo: number): void => {
      // The blank lines between blocks, kept short while not written in.
      for (let pos = gapFrom; pos < upTo;) {
        const line = state.doc.lineAt(pos);
        if (line.length === 0 && !touches(line.from, line.to)) found.push(gap.range(line.from));
        pos = line.to + 1;
      }
    };
    for (let i = 0; i + 1 < at.length; i += 2) {
      const from = at[i] ?? 0;
      // A block ends before the spaces that end its last line, but they
      // are written in it: a space typed at its end keeps it open.
      const to = state.doc.lineAt(at[i + 1] ?? from).to;
      gaps(from);
      gapFrom = Math.min(to + 1, state.doc.length);
      if (touches(from, to)) continue;
      const widget = new BlockWidget(render(doc.slice(from, to)), state.doc.lineAt(from).text);
      found.push(Decoration.replace({ widget, block: true }).range(from, to));
    }
    if (at.length > 0) gaps(state.doc.length);
    return Decoration.set(found, true);
  };
  const field = StateField.define<Preview>({
    create: (state) => ({ focused: false, decorations: build(state, false) }),
    update(value, tr) {
      let focused = value.focused;
      for (const e of tr.effects) if (e.is(focusEffect)) focused = e.value;
      if (!tr.docChanged && !tr.selection && focused === value.focused) return value;
      return { focused, decorations: build(tr.state, focused) };
    },
    provide: (f) => EditorView.decorations.from(f, (v) => v.decorations),
  });
  return [
    field,
    EditorView.focusChangeEffect.of((_state, focusing) => focusEffect.of(focusing)),
    EditorView.domEventHandlers({
      mousedown(event, view) {
        const target = event.target instanceof Element ? event.target : null;
        const block = target?.closest(".doc-block");
        if (!block) return false;
        // Links in a rendered block are followed, not edited.
        if (target?.closest("a[href]")) return true;
        event.preventDefault();
        // A question's fold folds it (on the click that follows), nothing
        // else.
        if (target?.closest(".doc-q-fold")) return true;
        // The question itself: the cursor goes to the end of its line.
        // Anywhere else: to the end of the block.
        const pos = view.posAtDOM(block);
        const line = view.state.doc.lineAt(pos);
        const end = target?.closest("summary") ? line.to : blockEnd(view.state, line.from);
        view.focus();
        view.dispatch({ selection: { anchor: end }, scrollIntoView: false });
        return true;
      },
      // A click on a question would fold it too: only one on its fold does.
      click(event) {
        const target = event.target instanceof Element ? event.target : null;
        if (target?.closest(".doc-block summary") && !target.closest(".doc-q-fold")) event.preventDefault();
        return false;
      },
    }),
    // Folding changes the block's height, and is kept while it is open.
    ViewPlugin.define((view) => {
      const toggled = (event: Event): void => {
        const q = event.target;
        if (!(q instanceof HTMLDetailsElement)) return;
        const block = q.closest<HTMLElement>(".doc-block");
        if (block) folds.set(block.dataset["head"] ?? "", !q.open);
        view.requestMeasure();
      };
      // "toggle" does not bubble.
      view.contentDOM.addEventListener("toggle", toggled, true);
      return { destroy: () => view.contentDOM.removeEventListener("toggle", toggled, true) };
    }),
  ];
}

/** Where the block that starts at `from` ends, its last line whole. */
function blockEnd(state: EditorState, from: number): number {
  const at = blocks(state.doc.toString());
  for (let i = 0; i + 1 < at.length; i += 2) {
    if ((at[i] ?? -1) === from) return state.doc.lineAt(at[i + 1] ?? from).to;
  }
  return from;
}
