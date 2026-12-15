//! Expansion of a document given as JSON text.
use crate::{
    Context,
    Environment,
    Expand,
    ExpandedDocument,
    Loader,
    Options,
    WarningHandler,
    document::{self, ContextOrigin},
    error::Error,
};
use rdfx::vocabulary::VocabularyMut;
use std::hash::Hash;

/// Error of [`expand_slice`].
///
/// Not `non_exhaustive`: a slice either is no JSON text or does not expand,
/// and the second case is the open [`Error`], so a caller handles both and
/// nothing else.
#[derive(Debug, thiserror::Error)]
pub enum SliceExpansionError<E> {
    /// The bytes are not one well-formed JSON text (RFC 8259).
    #[error("invalid JSON")]
    Syntax(#[from] jstrict::parse::Error),
    /// The JSON text is not a document the Expansion algorithm accepts.
    #[error(transparent)]
    Expansion(Error<E>),
}

/// Expands the JSON-LD document whose JSON text is `bytes`.
///
/// The text is parsed with `jstrict`'s non-recursive parser, expanded
/// exactly as [`Expand::expand_full`] expands the parsed value, and the
/// parsed tree is dropped before this returns, so no JSON tree outlives the
/// call. `context` is the initial active context: an empty one built with
/// `Context::new(base_url)` for a document that carries its own `@context`,
/// or one processed from the context the `expandContext` option or a context
/// URL names, which the caller can process once and reuse across documents.
/// A context processed out of the documents themselves is their own, and
/// [`expand_slice_in_document_context`] expands under it. Parsing, expansion
/// and the drop of the parsed tree are all bounded by memory, not by the
/// caller's native stack.
///
/// # Errors
///
/// [`SliceExpansionError::Syntax`] when `bytes` is not JSON, and
/// [`SliceExpansionError::Expansion`] for every failure `expand_full` reports.
pub async fn expand_slice<N, L, W>(
    bytes: &[u8],
    vocabulary: &mut N,
    context: Context<N::Iri, N::BlankId>,
    base_url: Option<&N::Iri>,
    loader: &L,
    options: Options,
    warnings: W,
) -> Result<ExpandedDocument<N::Iri, N::BlankId>, SliceExpansionError<L::Error>>
where
    N: VocabularyMut,
    N::Iri: Clone + Eq + Hash,
    N::BlankId: Clone + Eq + Hash,
    L: Loader,
    W: WarningHandler<N>,
{
    let document = jstrict::parse::parse_slice_value(bytes)?;
    document
        .expand_full(vocabulary, context, base_url, loader, options, warnings)
        .await
        .map_err(SliceExpansionError::Expansion)
}

/// Expands the JSON-LD document whose JSON text is `bytes`, `context` being
/// the active context the document's own top-level `@context` processed into.
///
/// The result is the expansion of the document with that `@context` written
/// in each of its top-level node objects, for a caller that took the
/// `@context` out and processed it once to reuse across documents. The two
/// entry points differ only for a context that does not propagate: the
/// algorithm processes an embedded `@context` after it rolls such a context
/// back (Expansion algorithm steps 7 and 9), so here the context applies to
/// the top-level node objects and is rolled back below them, where
/// [`expand_slice`], which takes `context` as an initial active context as the
/// `expandContext` option sets one, rolls it back at the top level already.
/// Parsing and the drop of the parsed tree are bounded as in [`expand_slice`].
///
/// # Errors
///
/// As [`expand_slice`].
pub async fn expand_slice_in_document_context<N, L, W>(
    bytes: &[u8],
    vocabulary: &mut N,
    context: Context<N::Iri, N::BlankId>,
    base_url: Option<&N::Iri>,
    loader: &L,
    options: Options,
    mut warnings: W,
) -> Result<ExpandedDocument<N::Iri, N::BlankId>, SliceExpansionError<L::Error>>
where
    N: VocabularyMut,
    N::Iri: Clone + Eq + Hash,
    N::BlankId: Clone + Eq + Hash,
    L: Loader,
    W: WarningHandler<N>,
{
    let document = jstrict::parse::parse_slice_value(bytes)?;
    document::expand(
        Environment {
            vocabulary,
            loader,
            warnings: &mut warnings,
        },
        &document,
        context,
        base_url,
        options,
        ContextOrigin::Document,
    )
    .await
    .map_err(SliceExpansionError::Expansion)
}
