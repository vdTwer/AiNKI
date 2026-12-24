//! The doc editor's view of `ainki-core`: block ranges in the editor's
//! units and blocks rendered exactly as the server renders them.
//!
//! JavaScript counts text in UTF-16 code units, Rust in UTF-8 bytes, so
//! every position that crosses over is converted here.

use ainki_core::doc::{self, Context, Entry};
use serde::Deserialize;
use wasm_bindgen::prelude::wasm_bindgen;

/// A doc of the index as the page sends it.
#[derive(Deserialize)]
struct Doc {
    id: i64,
    deck_id: i64,
    deck: String,
    title: String,
}

/// Renders the blocks of one doc: the docs its links can point to, its
/// deck and its id stay the same while it is open.
#[wasm_bindgen]
pub struct Renderer {
    index: Vec<Entry>,
    deck: i64,
    doc: Option<i64>,
}

#[wasm_bindgen]
impl Renderer {
    /// `index` is a JSON array of `{id, deck_id, deck, title}`.
    ///
    /// # Errors
    ///
    /// When `index` is not such an array.
    #[wasm_bindgen(constructor)]
    pub fn new(
        index: &str,
        deck: i64,
        doc: Option<i64>,
    ) -> Result<Self, String> {
        let docs: Vec<Doc> = serde_json::from_str(index)
            .map_err(|e| format!("doc index: {e}"))?;
        let index = docs
            .into_iter()
            .map(|d| Entry {
                id: d.id,
                deck_id: d.deck_id,
                deck: d.deck,
                title: d.title,
            })
            .collect();
        Ok(Self { index, deck, doc })
    }

    /// One block as HTML.
    #[must_use]
    pub fn render(&self, block: &str) -> String {
        let cx = Context { index: &self.index, deck: self.deck, doc: self.doc };
        doc::render_block(block, cx)
    }

    /// Whether a link target names a doc.
    #[must_use]
    pub fn exists(&self, target: &str) -> bool {
        doc::resolve(&self.index, self.deck, target).is_some()
    }
}

/// The top-level blocks of a doc as start, end, start, end, ... in UTF-16
/// code units.
#[wasm_bindgen]
#[must_use]
pub fn blocks(src: &str) -> Vec<u32> {
    let ranges = doc::blocks(src);
    let mut out = Vec::with_capacity(ranges.len() * 2);
    // Walk the text once, converting byte offsets in order.
    let mut units = 0_u32;
    let mut bytes = 0;
    let mut chars = src.chars();
    let mut to_units = |at: usize| {
        while bytes < at {
            let Some(c) = chars.next() else { break };
            bytes += c.len_utf8();
            units += u32::try_from(c.len_utf16()).unwrap_or(2);
        }
        units
    };
    for r in ranges {
        out.push(to_units(r.start));
        out.push(to_units(r.end));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::blocks;

    #[test]
    fn block_positions_count_utf16_units() {
        // "ä" is two bytes and one unit, "𝄞" four bytes and two units.
        let src = "ä𝄞\n\nb";
        assert_eq!(blocks(src), [0, 3, 5, 6]);
    }
}
