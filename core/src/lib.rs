//! What the `AiNKI` server and its page scripts share. The server links this
//! crate natively; the doc editor runs the same code as WebAssembly (see
//! `core-wasm`), so a preview in the browser is exactly the HTML the server
//! renders.

pub mod doc;
pub mod markdown;
pub mod tag;
