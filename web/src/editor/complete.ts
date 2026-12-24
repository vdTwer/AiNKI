/**
 * Completion while writing: titles after `[[` and tags after `#`.
 */
import type { Completion, CompletionContext, CompletionResult, CompletionSource } from "@codemirror/autocomplete";
import type { EditorView } from "@codemirror/view";

/** A doc that links can point to, as the page lists them. */
export interface IndexDoc {
  id: number;
  deck_id: number;
  /** The deck's stored name; nested decks as `Languages::Spanish`. */
  deck: string;
  title: string;
}

/** How a link from another deck names a doc (ainki_core::doc::qualified). */
function qualified(d: IndexDoc): string {
  return `${d.deck.split("::").map((p) => p.trim()).join("/")}/${d.title}`;
}

const lower = (s: string): string => s.trim().toLowerCase();

/**
 * Titles after `[[`. A doc in this deck, or one whose title no other doc
 * has, is offered by title; others by `Deck/Title`, as links resolve.
 */
export function linkSource(index: IndexDoc[], deck: () => number, self: number): CompletionSource {
  return (cx: CompletionContext): CompletionResult | null => {
    const m = cx.matchBefore(/\[\[[^[\]|#\n]*$/);
    if (!m) return null;
    const counts = new Map<string, number>();
    for (const d of index) counts.set(lower(d.title), (counts.get(lower(d.title)) ?? 0) + 1);
    const here = deck();
    const closed = cx.state.sliceDoc(cx.pos, cx.pos + 2) === "]]";
    const options: Completion[] = index
      .filter((d) => d.id !== self)
      .map((d) => {
        // The title alone finds it (as ainki_core::doc::resolve does): in
        // this deck, or the only doc with that title anywhere.
        const plain = d.deck_id === here || counts.get(lower(d.title)) === 1;
        const label = plain ? d.title : qualified(d);
        return {
          label,
          detail: d.deck.split("::").map((p) => p.trim()).join(" › "),
          type: "text",
          // The title, then past the closing brackets (typed already, or
          // added): writing goes on after the link.
          apply: (view: EditorView, _c: Completion, from: number, to: number): void => {
            const insert = closed ? label : `${label}]]`;
            view.dispatch({
              changes: { from, to, insert },
              selection: { anchor: from + label.length + 2 },
              userEvent: "input.complete",
            });
          },
          boost: d.deck_id === here ? 1 : 0,
        };
      });
    return { from: m.from + 2, options, validFor: /^[^[\]|#\n]*$/ };
  };
}

/** Tags after `#` at the start of a word. */
export function tagSource(tags: string[]): CompletionSource {
  return (cx: CompletionContext): CompletionResult | null => {
    const m = cx.matchBefore(/(?:^|[\s([{,;])#[\p{L}\p{N}_\-/]*$/u);
    if (!m) return null;
    const hash = m.text.lastIndexOf("#");
    // A bare # waits for a letter: it may become a heading.
    if (m.text.length - hash < 2 && !cx.explicit) return null;
    const options: Completion[] = tags.map((t) => ({ label: t, type: "keyword" }));
    return { from: m.from + hash + 1, options, validFor: /^[\p{L}\p{N}_\-/]*$/u };
  };
}
