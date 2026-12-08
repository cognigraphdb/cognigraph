//! Pure raw-document-to-prepared-chunk processing.
//!
//! The first governed preparation generation is deliberately text-only. It
//! accepts exact UTF-8 bytes, applies pinned mechanical normalization, and
//! emits deterministic byte-bounded chunks. It does not parse containers,
//! HTML, PDF, office formats, compressed input, or OCR output.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;
use unicode_normalization::{UnicodeNormalization, is_nfc};

use crate::preparation_unicode::first_divergent;

const MAX_METADATA_BYTES: usize = 1_024;

/// Unicode data generation frozen into the M23 preparation contract. The
/// linked tables are newer; [`crate::preparation_unicode`] proves and enforces
/// that every accepted input prepares exactly as under this generation.
pub const PREPARATION_UNICODE_VERSION: (u8, u8, u8) = (17, 0, 0);

/// One exact raw document selected by the caller's verified artifact layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawDocumentBytes {
    pub id: String,
    pub title: String,
    pub bytes: Vec<u8>,
}

/// One prepared chunk suitable for the M22 grounding input.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreparedChunkRow {
    pub id: String,
    pub title: String,
    pub text: String,
}

/// Which pinned preparation function to run. Governed plans name it by
/// preparer version, so each revision's output is frozen once released.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreparationRevision {
    /// Preparer version 1: every line join and packed-paragraph join is one
    /// ASCII space, so prepared text never contains a line break.
    V1,
    /// Preparer version 2: the lines of a paragraph are joined by one LF and
    /// packed paragraphs by one blank line (two LFs), so a heading, bullet or
    /// table line stays its own sentence for grounding. A split piece is
    /// rejoined by the whitespace character it was cut at.
    V2,
}

/// Resource limits and cooperative scheduling for one preparation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreparationOptions {
    pub max_document_count: usize,
    pub max_document_bytes: usize,
    pub max_total_document_bytes: usize,
    pub max_normalized_document_bytes: usize,
    pub max_total_normalized_bytes: usize,
    pub max_chunk_bytes: usize,
    pub max_chunk_count: usize,
    pub max_total_prepared_bytes: usize,
    pub yield_every_documents: usize,
    pub revision: PreparationRevision,
}

/// Closed failures produced by deterministic preparation.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum PreparationError {
    #[error("preparation limits must be positive and max_chunk_bytes must be at least four")]
    InvalidLimits,
    #[error("raw document set must not be empty")]
    EmptyDocumentSet,
    #[error("raw document count exceeds configured maximum of {max_document_count}")]
    DocumentCountExceeded { max_document_count: usize },
    #[error("raw document `{document_id}` is empty")]
    EmptyDocument { document_id: String },
    #[error("raw document `{document_id}` repeats an id")]
    DuplicateDocumentId { document_id: String },
    #[error(
        "raw document metadata must be NFC, control-free, reproducible under Unicode 17.0.0, and at most 1024 bytes; ids must also be non-blank"
    )]
    InvalidDocumentMetadata,
    #[error(
        "raw document `{document_id}` exceeds configured maximum of {max_document_bytes} bytes"
    )]
    DocumentBytesExceeded {
        document_id: String,
        max_document_bytes: usize,
    },
    #[error("raw document set exceeds configured maximum of {max_total_document_bytes} bytes")]
    TotalDocumentBytesExceeded { max_total_document_bytes: usize },
    #[error("raw document `{document_id}` is not valid UTF-8")]
    InvalidUtf8 { document_id: String },
    #[error("raw document `{document_id}` contains an unsupported control character")]
    UnsupportedControl { document_id: String },
    #[error(
        "raw document `{document_id}` contains U+{code_point:04X}, which Unicode 17.0.0 preparation cannot reproduce"
    )]
    UnsupportedUnicodeCharacter {
        document_id: String,
        code_point: u32,
    },
    #[error("raw document `{document_id}` is empty after normalization")]
    EmptyNormalizedDocument { document_id: String },
    #[error(
        "normalized document `{document_id}` exceeds configured maximum of {max_normalized_document_bytes} bytes"
    )]
    NormalizedDocumentBytesExceeded {
        document_id: String,
        max_normalized_document_bytes: usize,
    },
    #[error(
        "normalized document set exceeds configured maximum of {max_total_normalized_bytes} bytes"
    )]
    TotalNormalizedBytesExceeded { max_total_normalized_bytes: usize },
    #[error("prepared chunk count exceeds configured maximum of {max_chunk_count}")]
    ChunkCountExceeded { max_chunk_count: usize },
    #[error(
        "prepared chunk text exceeds configured aggregate maximum of {max_total_prepared_bytes} bytes"
    )]
    TotalPreparedBytesExceeded { max_total_prepared_bytes: usize },
}

/// Prepare exact UTF-8 documents into sorted, unique, byte-bounded chunks.
///
/// Semantics are intentionally mechanical and locale-independent:
///
/// 1. strip one leading UTF-8 BOM;
/// 2. map CRLF and bare CR to LF;
/// 3. normalize Unicode to NFC;
/// 4. treat blank lines as paragraph boundaries, trim Unicode whitespace at
///    each line edge, collapse interior runs to one ASCII space, and reject a
///    document with no non-blank paragraph;
/// 5. join the lines of a paragraph, and later the packed paragraphs, as the
///    [`PreparationRevision`] says;
/// 6. greedily pack paragraphs to `max_chunk_bytes`; overlong paragraphs split
///    first after `.`, `!`, or `?` followed by whitespace or end of input, then
///    at whitespace, then at the largest valid UTF-8 boundary that fits.
///
/// Chunk ids are the full SHA-256 of the raw document id plus a zero-based
/// eight-digit ordinal. Results are sorted by chunk id, so input permutation
/// cannot affect the canonical prepared corpus.
pub async fn prepare_documents(
    documents: &[RawDocumentBytes],
    options: PreparationOptions,
) -> Result<Vec<PreparedChunkRow>, PreparationError> {
    if options.max_document_count == 0
        || options.max_document_bytes == 0
        || options.max_total_document_bytes == 0
        || options.max_normalized_document_bytes == 0
        || options.max_total_normalized_bytes == 0
        || options.max_chunk_bytes < 4
        || options.max_chunk_count == 0
        || options.max_total_prepared_bytes == 0
        || options.yield_every_documents == 0
    {
        return Err(PreparationError::InvalidLimits);
    }
    if documents.is_empty() {
        return Err(PreparationError::EmptyDocumentSet);
    }
    if documents.len() > options.max_document_count {
        return Err(PreparationError::DocumentCountExceeded {
            max_document_count: options.max_document_count,
        });
    }

    let mut ordered = documents.iter().collect::<Vec<_>>();
    ordered.sort_by(|left, right| left.id.cmp(&right.id));
    let mut seen_ids = HashSet::with_capacity(ordered.len());
    let mut total_bytes = 0_usize;
    let mut total_normalized_bytes = 0_usize;
    let mut total_prepared_bytes = 0_usize;
    let mut chunks = Vec::new();

    for (document_index, document) in ordered.into_iter().enumerate() {
        if document.id.trim().is_empty()
            || document.id.len() > MAX_METADATA_BYTES
            || document.id.chars().any(char::is_control)
            || !is_nfc(&document.id)
            || document.title.len() > MAX_METADATA_BYTES
            || document.title.chars().any(char::is_control)
            || !is_nfc(&document.title)
            || first_divergent(&document.id).is_some()
            || first_divergent(&document.title).is_some()
        {
            return Err(PreparationError::InvalidDocumentMetadata);
        }
        if !seen_ids.insert(document.id.as_str()) {
            return Err(PreparationError::DuplicateDocumentId {
                document_id: document.id.clone(),
            });
        }
        if document.bytes.is_empty() {
            return Err(PreparationError::EmptyDocument {
                document_id: document.id.clone(),
            });
        }
        if document.bytes.len() > options.max_document_bytes {
            return Err(PreparationError::DocumentBytesExceeded {
                document_id: document.id.clone(),
                max_document_bytes: options.max_document_bytes,
            });
        }
        total_bytes = total_bytes.checked_add(document.bytes.len()).ok_or(
            PreparationError::TotalDocumentBytesExceeded {
                max_total_document_bytes: options.max_total_document_bytes,
            },
        )?;
        if total_bytes > options.max_total_document_bytes {
            return Err(PreparationError::TotalDocumentBytesExceeded {
                max_total_document_bytes: options.max_total_document_bytes,
            });
        }

        let paragraphs = normalize_document(
            document,
            options.max_normalized_document_bytes,
            options.revision,
        )?;
        let paragraph_join = match options.revision {
            PreparationRevision::V1 => " ",
            PreparationRevision::V2 => "\n\n",
        };
        // Revision 1 measured the paragraphs joined by one LF; revision 2
        // measures them as they are packed, joined by one blank line.
        let normalized_len = paragraphs
            .iter()
            .map(String::len)
            .sum::<usize>()
            .saturating_add(
                (paragraphs.len() - 1).saturating_mul(match options.revision {
                    PreparationRevision::V1 => 1,
                    PreparationRevision::V2 => paragraph_join.len(),
                }),
            );
        total_normalized_bytes = total_normalized_bytes.checked_add(normalized_len).ok_or(
            PreparationError::TotalNormalizedBytesExceeded {
                max_total_normalized_bytes: options.max_total_normalized_bytes,
            },
        )?;
        if total_normalized_bytes > options.max_total_normalized_bytes {
            return Err(PreparationError::TotalNormalizedBytesExceeded {
                max_total_normalized_bytes: options.max_total_normalized_bytes,
            });
        }
        let mut current = String::new();
        let document_key = digest_hex(document.id.as_bytes());
        let mut ordinal = 0_usize;
        for paragraph in &paragraphs {
            visit_bounded_pieces(paragraph, options.max_chunk_bytes, |piece, cut_at| {
                let join = match (options.revision, cut_at) {
                    (PreparationRevision::V1, _) => " ",
                    (PreparationRevision::V2, Cut::ParagraphStart) => paragraph_join,
                    (PreparationRevision::V2, Cut::Whitespace('\n')) => "\n",
                    (PreparationRevision::V2, _) => " ",
                };
                let separator = if current.is_empty() { 0 } else { join.len() };
                if !current.is_empty()
                    && current.len() + separator + piece.len() > options.max_chunk_bytes
                {
                    emit_chunk(
                        &mut chunks,
                        &document_key,
                        &document.title,
                        ordinal,
                        std::mem::take(&mut current),
                        &mut total_prepared_bytes,
                        options,
                    )?;
                    ordinal += 1;
                }
                if !current.is_empty() {
                    current.push_str(join);
                }
                current.push_str(piece);
                Ok(())
            })?;
        }
        if !current.is_empty() {
            emit_chunk(
                &mut chunks,
                &document_key,
                &document.title,
                ordinal,
                current,
                &mut total_prepared_bytes,
                options,
            )?;
        }

        if (document_index + 1) % options.yield_every_documents == 0 {
            tokio::task::yield_now().await;
        }
    }

    chunks.sort();
    Ok(chunks)
}

/// The non-blank paragraphs of a document, each with its lines collapsed and
/// joined as the revision says. Never empty.
fn normalize_document(
    document: &RawDocumentBytes,
    max_normalized_document_bytes: usize,
    revision: PreparationRevision,
) -> Result<Vec<String>, PreparationError> {
    let raw = std::str::from_utf8(&document.bytes).map_err(|_| PreparationError::InvalidUtf8 {
        document_id: document.id.clone(),
    })?;
    let raw = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    if raw
        .chars()
        .any(|character| character.is_control() && !matches!(character, '\r' | '\n' | '\t'))
    {
        return Err(PreparationError::UnsupportedControl {
            document_id: document.id.clone(),
        });
    }
    if let Some(character) = first_divergent(raw) {
        return Err(PreparationError::UnsupportedUnicodeCharacter {
            document_id: document.id.clone(),
            code_point: u32::from(character),
        });
    }

    let newline_normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    let nfc = newline_normalized.nfc().collect::<String>();
    if nfc.len() > max_normalized_document_bytes {
        return Err(PreparationError::NormalizedDocumentBytesExceeded {
            document_id: document.id.clone(),
            max_normalized_document_bytes,
        });
    }

    let mut paragraphs = Vec::new();
    let mut paragraph = String::new();
    for line in nfc.split('\n') {
        let collapsed = collapse_whitespace(line);
        if collapsed.is_empty() {
            if !paragraph.is_empty() {
                paragraphs.push(std::mem::take(&mut paragraph));
            }
        } else {
            if !paragraph.is_empty() {
                paragraph.push(match revision {
                    PreparationRevision::V1 => ' ',
                    PreparationRevision::V2 => '\n',
                });
            }
            paragraph.push_str(&collapsed);
        }
    }
    if !paragraph.is_empty() {
        paragraphs.push(paragraph);
    }
    if paragraphs.is_empty() {
        return Err(PreparationError::EmptyNormalizedDocument {
            document_id: document.id.clone(),
        });
    }
    Ok(paragraphs)
}

fn collapse_whitespace(value: &str) -> String {
    let mut output = String::new();
    let mut pending_space = false;
    for character in value.chars() {
        if character.is_whitespace() {
            pending_space = !output.is_empty();
        } else {
            if pending_space {
                output.push(' ');
                pending_space = false;
            }
            output.push(character);
        }
    }
    output
}

/// Where a piece begins relative to the text before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cut {
    /// The first piece of a paragraph.
    ParagraphStart,
    /// A later piece, cut where this whitespace character was removed.
    Whitespace(char),
    /// A later piece, cut inside a token with no whitespace removed.
    Hard,
}

fn visit_bounded_pieces<E>(
    value: &str,
    max_bytes: usize,
    mut visit: impl FnMut(&str, Cut) -> Result<(), E>,
) -> Result<(), E> {
    let mut remaining = value;
    let mut cut_at = Cut::ParagraphStart;
    while remaining.len() > max_bytes {
        let hard = largest_boundary_at_or_before(remaining, max_bytes);
        let prefix = &remaining[..hard];
        let sentence = prefix
            .char_indices()
            .filter_map(|(index, character)| {
                matches!(character, '.' | '!' | '?').then_some(index + character.len_utf8())
            })
            .rfind(|end| {
                *end == remaining.len()
                    || remaining[*end..]
                        .chars()
                        .next()
                        .is_some_and(char::is_whitespace)
            });
        let whitespace = prefix
            .char_indices()
            .filter_map(|(index, character)| character.is_whitespace().then_some(index))
            .next_back();
        let cut = sentence
            .or(whitespace)
            .filter(|cut| *cut > 0)
            .unwrap_or(hard);
        let piece = remaining[..cut].trim_end();
        if !piece.is_empty() {
            visit(piece, cut_at)?;
        }
        // Collapsed text holds at most one whitespace character at a cut, and
        // it is the first character after the trimmed piece.
        cut_at = remaining[piece.len()..]
            .chars()
            .next()
            .filter(|character| character.is_whitespace())
            .map_or(Cut::Hard, Cut::Whitespace);
        remaining = remaining[cut..].trim_start();
    }
    if !remaining.is_empty() {
        visit(remaining, cut_at)?;
    }
    Ok(())
}

fn emit_chunk(
    chunks: &mut Vec<PreparedChunkRow>,
    document_key: &str,
    title: &str,
    ordinal: usize,
    text: String,
    total_prepared_bytes: &mut usize,
    options: PreparationOptions,
) -> Result<(), PreparationError> {
    if chunks.len() >= options.max_chunk_count {
        return Err(PreparationError::ChunkCountExceeded {
            max_chunk_count: options.max_chunk_count,
        });
    }
    *total_prepared_bytes = total_prepared_bytes.checked_add(text.len()).ok_or(
        PreparationError::TotalPreparedBytesExceeded {
            max_total_prepared_bytes: options.max_total_prepared_bytes,
        },
    )?;
    if *total_prepared_bytes > options.max_total_prepared_bytes {
        return Err(PreparationError::TotalPreparedBytesExceeded {
            max_total_prepared_bytes: options.max_total_prepared_bytes,
        });
    }
    chunks.push(PreparedChunkRow {
        id: format!("d-{document_key}-c{ordinal:08}"),
        title: title.to_string(),
        text,
    });
    Ok(())
}

fn largest_boundary_at_or_before(value: &str, max_bytes: usize) -> usize {
    let mut boundary = max_bytes.min(value.len());
    while boundary > 0 && !value.is_char_boundary(boundary) {
        boundary -= 1;
    }
    boundary.max(value.chars().next().map_or(0, char::len_utf8))
}

fn digest_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .fold(String::with_capacity(64), |mut output, byte| {
            use std::fmt::Write as _;
            let _ = write!(output, "{byte:02x}");
            output
        })
}

#[cfg(test)]
#[path = "preparation_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "preparation_line_tests.rs"]
mod line_tests;
