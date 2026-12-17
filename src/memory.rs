//! The memory of the extension. How much there is depends on the host and on other queries, and an allocation that fails
//! in a library ends the runtime. So the memory that a document needs is checked before it is parsed.

use std::hint::black_box;

use dbdcx::Error;
use dbdcx::runtime::logging::Level;
use serde_json::json;

use crate::log;

/// The memory of a parsed document per byte of its text: the nodes, their names and texts, and the parser's own tree.
const BYTES_PER_BYTE: usize = 8;
/// For everything besides the document, like batches.
const WORKING_MEMORY: usize = 8 * 1024 * 1024;

pub fn too_large() -> Error {
    Error::new("the document is too large for the memory of the extension")
}

/// Fails if a document of this size would not fit.
pub fn check(text_bytes: usize) -> Result<(), Error> {
    let bytes = text_bytes.saturating_mul(BYTES_PER_BYTE).saturating_add(WORKING_MEMORY);
    let mut memory = Vec::<u8>::new();
    if memory.try_reserve_exact(bytes).is_err() {
        // Users learn that the document is too large, those who run the host by how much
        log(
            Level::Error,
            "too-large",
            json!({"text_bytes": text_bytes, "needed_bytes": bytes}),
        );
        return Err(too_large());
    }
    // Else the compiler may remove the allocation
    black_box(memory);
    Ok(())
}
