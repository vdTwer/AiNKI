/**
 * Completion while writing: titles after `[[`.
 */
import type { Completion, CompletionContext, CompletionResult, CompletionSource } from "@codemirror/autocomplete";
import type { EditorView } from "@codemirror/view";

/** A doc that links can point to, as the page lists them. */
export interface IndexDoc {
  id: number;
  title: string;
}

/**
 * Titles after `[[`. A title is unique among a person's docs, so the title
 * alone names the doc (as ainki_core::doc::resolve finds it).
 */
export function linkSource(index: IndexDoc[], self: number): CompletionSource {
  return (cx: CompletionContext): CompletionResult | null => {
    const m = cx.matchBefore(/\[\[[^[\]|#\n]*$/);
    if (!m) return null;
    const closed = cx.state.sliceDoc(cx.pos, cx.pos + 2) === "]]";
    const options: Completion[] = index
      .filter((d) => d.id !== self)
      .map((d) => {
        const label = d.title;
        return {
          label,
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
        };
      });
    return { from: m.from + 2, options, validFor: /^[^[\]|#\n]*$/ };
  };
}
