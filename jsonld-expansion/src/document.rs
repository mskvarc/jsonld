use super::expand_element;
use crate::{ActiveProperty, Error, Expanded, Loader, Options, WarningHandler};
use jsonld_context_processing::ProcessingCache;
use jsonld_core::{Context, Environment, ExpandedDocument, IndexedObject, Object};
use jstrict::Value;
use rdfx::vocabulary::VocabularyMut;
use std::hash::Hash;

/// What the active context a document is expanded from stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ContextOrigin {
    /// An initial active context, as the `expandContext` option and a context
    /// URL set one: a context that does not propagate is rolled back on every
    /// node object, the top-level ones included (Expansion algorithm step 7).
    Initial,
    /// The active context the document's own top-level `@context` processed
    /// into. The algorithm processes an embedded `@context` (step 9) after the
    /// roll back of step 7, so a context that does not propagate still applies
    /// to the top-level node objects and is rolled back below them.
    Document,
}

/// Expands a whole JSON-LD document: expands its root element, then applies
/// the specification's post-processing of the top-level result.
///
/// This is the entry point behind the [`Expand`](crate::Expand) trait, whose
/// [`expand`](crate::Expand::expand) and
/// [`expand_with`](crate::Expand::expand_with) methods build the environment
/// and the initial context for you.
pub(crate) async fn expand<'a, N, L, W>(
    env: Environment<'a, N, L, W>,
    document: &'a Value,
    active_context: Context<N::Iri, N::BlankId>,
    base_url: Option<&'a N::Iri>,
    options: Options,
    origin: ContextOrigin,
) -> Result<ExpandedDocument<N::Iri, N::BlankId>, Error<L::Error>>
where
    N: VocabularyMut,
    N::Iri: Clone + Eq + Hash,
    N::BlankId: Clone + Eq + Hash,
    L: Loader,
    W: WarningHandler<N>,
{
    // When the expansion result is a single object that is an unnamed graph
    // (a node object whose only entry is `@graph`), the document is the
    // content of that graph. Otherwise the object stands alone, unless it is
    // free-floating and gets dropped.
    fn single<T: Eq + Hash, B: Eq + Hash>(obj: IndexedObject<T, B>) -> ExpandedDocument<T, B> {
        match obj.into_unnamed_graph() {
            Ok(graph) => ExpandedDocument::from(graph),
            Err(obj) => {
                let mut result = ExpandedDocument::new();
                if filter_top_level_item(&obj) {
                    result.insert(obj);
                }
                result
            }
        }
    }

    // One processing cache per document: a document whose nodes each carry the
    // same `@context` (a batch of entities, say) processes it once instead of
    // once per node. The cache verifies every hit against its inputs, and one
    // document is expanded against one loader, which is the scope it requires.
    let cache = ProcessingCache::new();
    // `from_map` is the flag that suspends the roll back of step 7, and an
    // array passes it on to its items, so each top-level node object is read
    // under a document context as it would be with the `@context` in it.
    let from_map = origin == ContextOrigin::Document;
    let expanded = expand_element(env, &active_context, ActiveProperty::None, document, base_url, options, from_map, Some(&cache)).await?;
    match expanded {
        Expanded::Null => Ok(ExpandedDocument::new()),
        Expanded::Object(obj) => Ok(single(obj)),
        Expanded::Array(ary) => match <[_; 1]>::try_from(ary) {
            Ok([obj]) => Ok(single(obj)),
            Err(ary) => Ok(ary.into_iter().filter(filter_top_level_item).collect()),
        },
    }
}

/// Checks whether an expanded object may stay at the top level of a document
/// or of a `@graph` entry.
///
/// A value object in such a position describes no subject: the specification
/// calls it free-floating and drops it.
pub(crate) fn filter_top_level_item<T, B>(item: &IndexedObject<T, B>) -> bool {
    !matches!(item.inner(), Object::Value(_))
}
