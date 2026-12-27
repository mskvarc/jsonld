use crate::{
    Options,
    TypeLangValue,
    value_hint::{IntoValueFeatures, ValueFeatures, ValueHint, ValueShape},
};
use contextual::WithContext;
use jsonld_core::{
    Container,
    Context,
    Indexed,
    Nullable,
    ProcessingMode,
    Term,
    Type,
    context::{
        CACHED_KEYWORDS,
        CompactIriKeyRef,
        KeywordAliases,
        MAX_REMEMBERED_BYTES,
        inverse::{LangSelection, Selection, TypeSelection},
    },
    object,
};
use jsonld_syntax::{Keyword, is_keyword, is_keyword_like};
use rdfx::vocabulary::Vocabulary;
use smallvec::SmallVec;
use std::{hash::Hash, sync::Arc};

/// An IRI cannot be written out because it would be read back as a compact IRI.
///
/// Raised when neither a term nor a compact IRI could be found for an IRI whose
/// scheme is itself a term of the active context: emitting the IRI verbatim
/// would make a reader expand `scheme:rest` through that term instead.
///
/// The [specification][1] narrows this to terms whose `prefix` flag is set and
/// to IRIs with no authority component (no `//`); the check here does not
/// distinguish those cases and so can fire slightly more often.
///
/// [1]: https://www.w3.org/TR/json-ld-api/#iri-compaction
#[derive(Debug, Clone, Copy, thiserror::Error)]
#[error("IRI confused with prefix")]
pub struct IriConfusedWithPrefix;

/// Checks whether the compact IRI `key:suffix` is a better candidate than the
/// current best `current`.
///
/// The rule is *shortest first, then lexicographically least*: a shorter
/// candidate always wins, and among candidates of equal length the byte-wise
/// smallest wins. This is the ordering the JSON-LD API specification prescribes
/// for [IRI compaction][1] ("shorter or the same length but lexicographically
/// less than compact IRI"), and it matches what `jsonld.js` produces.
///
/// Note that this is *not* the same as `candidate.len() <= current.len() &&
/// candidate < current`: that stricter test rejects a shorter candidate whose
/// first differing byte is larger, for example `zz:a` against `aaaa:a`.
///
/// `candidate_len` is `key.len() + 1 + suffix.len()`, passed in so the length
/// comparison — which settles almost every call — costs nothing. The
/// concatenation is only walked, never materialized, so no allocation happens
/// on this path.
///
/// [1]: https://www.w3.org/TR/json-ld-api/#iri-compaction
fn candidate_beats(key: &str, suffix: &str, candidate_len: usize, current: &str) -> bool {
    use std::cmp::Ordering;
    match candidate_len.cmp(&current.len()) {
        Ordering::Less => true,
        Ordering::Greater => false,
        Ordering::Equal => {
            let cand = key.bytes().chain(std::iter::once(b':')).chain(suffix.bytes());
            cand.cmp(current.bytes()) == Ordering::Less
        }
    }
}

/// One-entry memo over a run of values compacted against the same term.
///
/// The container list and the type/language selection are the only things
/// [`compact_iri_full`] derives from its `value` argument; everything after
/// them — the inverse-context search and the compact-IRI fallback — reads the
/// value only through whether it is present at all. So two values producing the
/// same pair produce the same term, and consecutive values of one property
/// almost always do: an array of value objects, an array of node references.
///
/// Both halves of the key are handed over by move once the algorithm is done
/// with them, so a miss costs a comparison and no allocation.
///
/// The key covers the value **only**: a memo is valid while `vocabulary`,
/// `active_context`, `var`, `vocab`, `reverse` and `options` are held fixed.
/// Build one immediately before such a loop and drop it after.
pub(crate) struct CompactIriMemo<'a, T> {
    key: Option<MemoKey<'a, T>>,
    result: Option<Arc<str>>,
}

struct MemoKey<'a, T> {
    containers: SmallVec<[Container; 8]>,
    selection: Selection<'a, T>,
}

impl<T> CompactIriMemo<'_, T> {
    pub fn new() -> Self {
        Self { key: None, result: None }
    }
}

impl<'a, T: PartialEq> CompactIriMemo<'a, T> {
    // The two layers mean different things: the outer `None` is a memo miss,
    // the inner `None` is a remembered "no compact IRI applies". Collapsing them
    // would recompute the negative case on every lookup.
    #[allow(clippy::option_option)]
    fn get(&self, containers: &[Container], selection: &Selection<'a, T>) -> Option<Option<Arc<str>>> {
        let key = self.key.as_ref()?;
        (key.containers.as_slice() == containers && key.selection == *selection).then(|| self.result.clone())
    }

    fn store(&mut self, containers: SmallVec<[Container; 8]>, selection: Selection<'a, T>, result: Option<Arc<str>>) {
        self.key = Some(MemoKey { containers, selection });
        self.result = result;
    }
}

/// Compacts `var` into a term, compact IRI or relative IRI reference, without
/// considering any value.
///
/// Runs the [IRI compaction algorithm][1] with no value, which is how keys,
/// `@type` values, `@id` values and the values of `@vocab`-typed terms are
/// compacted. `vocab` is `true` where `@vocab` applies (keys, `@type` values,
/// `@vocab`-typed values) and `false` for `@id` values, which may then become
/// IRI references relative to the active context's base IRI. `reverse`
/// restricts selection to terms declared with `@reverse`. Of `options`, only
/// `processing_mode` and `identifiers_as_compact_iris` are read.
///
/// `active_context` is a processed context, typically the one
/// [`Process`][jsonld_context_processing::Process] produced for the
/// document's `@context`. Returns `None` when `var` is [`Term::Null`].
///
/// Memoized per active context: a repeated `(var, vocab, reverse, processing
/// mode, compact IRI allowed)` lookup returns the cached result instead of
/// rerunning the algorithm. The processing mode belongs in the key because
/// term selection depends on it — an `@index` container term, for instance,
/// is only eligible for an index-less value under JSON-LD 1.1.
///
/// [1]: https://www.w3.org/TR/json-ld-api/#iri-compaction
///
/// # Errors
///
/// Returns [`IriConfusedWithPrefix`] when `var` can only be written out in
/// full and would then be read back as a compact IRI.
pub fn compact_iri<N>(
    vocabulary: &N,
    active_context: &Context<N::Iri, N::BlankId>,
    var: &Term<N::Iri, N::BlankId>,
    vocab: bool,
    reverse: bool,
    options: Options,
) -> Result<Option<Arc<str>>, IriConfusedWithPrefix>
where
    N: Vocabulary,
    N::Iri: Clone + Hash + Eq,
    N::BlankId: Clone + Hash + Eq,
{
    let cache = active_context.compact_iri_cache();
    let compact_iri_allowed = vocab || options.identifiers_as_compact_iris;
    if let Some(hit) = cache.get(&CompactIriKeyRef(var, vocab, reverse, options.processing_mode, compact_iri_allowed)) {
        return Ok(hit);
    }

    let result = compact_iri_full::<N, ValueHint<N::Iri, N::BlankId>>(vocabulary, active_context, var, None, vocab, reverse, options, None)?;

    if var.with(vocabulary).as_str().len() <= MAX_REMEMBERED_BYTES {
        cache.insert((var.clone(), vocab, reverse, options.processing_mode, compact_iri_allowed), result.clone());
    }
    Ok(result)
}

/// Returns the key a keyword compacts to under the active context, which is
/// either an alias the context defines for it or the keyword itself.
///
/// Restricted to the keywords compaction emits (see [`CACHED_KEYWORDS`]). All
/// of their aliases are resolved on first use through [`compact_iri`] and
/// cached on the active context, once per processing mode, so that the many
/// keyword call sites throughout compaction cost a slice index instead of a
/// lock, a hash lookup and a run of the IRI compaction algorithm.
///
/// A keyword with no alias falls back to its own spelling rather than to
/// `None`, so callers always get a usable key.
///
/// Compaction emits `@id`, `@type`, `@value`, `@language`, `@direction`,
/// `@index`, `@list`, `@graph`, `@included`, `@reverse`, `@set`, `@json` and
/// `@none`; any other keyword is returned as spelled, without consulting the
/// active context.
pub fn keyword_alias<'a, N>(vocabulary: &N, active_context: &'a Context<N::Iri, N::BlankId>, options: Options, k: Keyword) -> &'a str
where
    N: Vocabulary,
    N::Iri: Clone + Hash + Eq,
    N::BlankId: Clone + Hash + Eq,
{
    let aliases = active_context.keyword_aliases_or_init(options.processing_mode, || {
        let arr: [Box<str>; 13] = std::array::from_fn(|i| {
            let kw = CACHED_KEYWORDS[i];
            match compact_iri(vocabulary, active_context, &Term::Keyword(kw), true, false, options).ok().flatten() {
                Some(arc) => Box::<str>::from(&*arc),
                None => Box::<str>::from(kw.into_str()),
            }
        });
        KeywordAliases::new(arr)
    });
    aliases.get(k)
}

/// Compacts `var` into the term best suited to holding `value`.
///
/// Runs the [IRI compaction algorithm][1] with a value, so that
/// [term selection][2] may prefer a term whose container, type or language
/// mapping matches `value`. This is how a property is compacted for each of
/// its values; `vocab` is then `true`. Unlike [`compact_iri`], the result is
/// not memoized.
///
/// [`compact_iri_with_hint`] selects the same term from a [`ValueHint`]
/// describing the value instead of the value itself.
///
/// [1]: https://www.w3.org/TR/json-ld-api/#iri-compaction
/// [2]: https://www.w3.org/TR/json-ld-api/#term-selection
///
/// # Errors
///
/// Returns [`IriConfusedWithPrefix`] when `var` can only be written out in
/// full and would then be read back as a compact IRI.
pub fn compact_iri_with<N, O>(
    vocabulary: &N,
    active_context: &Context<N::Iri, N::BlankId>,
    var: &Term<N::Iri, N::BlankId>,
    value: &Indexed<O>,
    vocab: bool,
    reverse: bool,
    options: Options,
) -> Result<Option<Arc<str>>, IriConfusedWithPrefix>
where
    N: Vocabulary,
    N::Iri: Clone + Hash + Eq,
    N::BlankId: Clone + Hash + Eq,
    O: object::Any<N::Iri, N::BlankId>,
{
    compact_iri_full(vocabulary, active_context, var, Some(value), vocab, reverse, options, None)
}

/// Compacts `var` into the term best suited to holding the value `hint`
/// describes.
///
/// Selects exactly the term [`compact_iri_with`] selects for the expanded
/// object `hint` describes, without that object having to exist: a caller
/// rendering its own data model describes each value by its kind, `@id`,
/// `@type`, `@language`, `@direction` and whether it has an `@index`. A
/// property is compacted with `vocab` set to `true`; `reverse` restricts
/// selection to terms declared with `@reverse`. Not memoized.
///
/// # Errors
///
/// Returns [`IriConfusedWithPrefix`] when `var` can only be written out in
/// full and would then be read back as a compact IRI.
pub fn compact_iri_with_hint<'a, N>(
    vocabulary: &N,
    active_context: &'a Context<N::Iri, N::BlankId>,
    var: &Term<N::Iri, N::BlankId>,
    hint: ValueHint<'a, N::Iri, N::BlankId>,
    vocab: bool,
    reverse: bool,
    options: Options,
) -> Result<Option<Arc<str>>, IriConfusedWithPrefix>
where
    N: Vocabulary,
    N::Iri: Clone + Hash + Eq,
    N::BlankId: Clone + Hash + Eq,
{
    compact_iri_full(vocabulary, active_context, var, Some(hint), vocab, reverse, options, None)
}

/// Compacts `var` into the term best suited to holding `value`, reusing `memo`
/// across values that select the same term.
///
/// See [`CompactIriMemo`] for the conditions under which one memo may be shared
/// by successive calls.
pub(crate) fn compact_iri_with_memo<'a, N, O>(
    vocabulary: &N,
    active_context: &'a Context<N::Iri, N::BlankId>,
    var: &Term<N::Iri, N::BlankId>,
    value: &'a Indexed<O>,
    vocab: bool,
    reverse: bool,
    options: Options,
    memo: &mut CompactIriMemo<'a, N::Iri>,
) -> Result<Option<Arc<str>>, IriConfusedWithPrefix>
where
    N: Vocabulary,
    N::Iri: Clone + Hash + Eq,
    N::BlankId: Clone + Hash + Eq,
    O: object::Any<N::Iri, N::BlankId>,
{
    compact_iri_full(vocabulary, active_context, var, Some(value), vocab, reverse, options, Some(memo))
}

/// Runs the [IRI compaction algorithm][1] on `var`.
///
/// Returns the shortest key that expands back to `var` under `active_context`:
/// a term from the inverse context if one is compatible, otherwise a compact
/// IRI, a `@vocab`-relative suffix, a base-relative IRI reference, or `var`
/// itself. Returns `None` when `var` is null.
///
/// `vocab` says the result will be used where `@vocab` applies — as a key, an
/// `@type` value, or the value of a `@vocab`-typed term — which is what makes
/// the inverse-context search and `@vocab` suffixing eligible at all. `reverse`
/// says `var` is being compacted as a reverse property, restricting selection to
/// terms declared with `@reverse`. `value`, when given, lets the search prefer a
/// term whose container, type or language mapping fits it. `memo` short-circuits
/// the search for a run of values that all select the same term; see
/// [`CompactIriMemo`].
///
/// `value` is either an expanded object or a [`ValueHint`]; both are reduced
/// to the same [`ValueFeatures`] before anything reads them.
///
/// [1]: https://www.w3.org/TR/json-ld-api/#iri-compaction
pub(crate) fn compact_iri_full<'a, N, V>(
    vocabulary: &N,
    active_context: &'a Context<N::Iri, N::BlankId>,
    var: &Term<N::Iri, N::BlankId>,
    value: Option<V>,
    vocab: bool,
    reverse: bool,
    options: Options,
    mut memo: Option<&mut CompactIriMemo<'a, N::Iri>>,
) -> Result<Option<Arc<str>>, IriConfusedWithPrefix>
where
    N: Vocabulary,
    N::Iri: Clone + Hash + Eq,
    N::BlankId: Clone + Hash + Eq,
    V: IntoValueFeatures<'a, N::Iri, N::BlankId>,
{
    if var.is_null() {
        return Ok(None);
    }

    let has_value = value.is_some();
    let compact_iri_allowed = vocab || options.identifiers_as_compact_iris;

    if vocab && let Some(entry) = active_context.inverse().get(var) {
        let value = value.map(|value| value.into_value_features(active_context));

        // Initialize containers to an empty array.
        // This array will be used to keep track of an ordered list of preferred container
        // mapping for a term, based on what is compatible with value.
        let mut containers: SmallVec<[Container; 8]> = SmallVec::new();
        let mut type_lang_value = None;

        if let Some(value) = &value
            && value.has_index
            && !value.is_graph()
        {
            containers.push(Container::Index);
            containers.push(Container::IndexSet);
        }

        let mut has_index = false;
        let mut is_simple_value = false; // value object with no type, no index, no language and no direction.
        let value_id = value.as_ref().and_then(ValueFeatures::id);
        let is_empty_list = value.as_ref().is_some_and(ValueFeatures::is_empty_list);

        if reverse {
            type_lang_value = Some(TypeLangValue::Type(TypeSelection::Reverse));
            containers.push(Container::Set);
        } else {
            let shape = value.map(|v| {
                has_index = v.has_index;
                v.shape
            });

            match shape {
                Some(ValueShape::List {
                    common_type, common_lang_dir, ..
                }) => {
                    if !has_index {
                        containers.push(Container::List);
                    }

                    if let Some(common_type) = common_type {
                        type_lang_value = Some(TypeLangValue::Type(TypeSelection::Type(common_type)));
                    } else {
                        type_lang_value = Some(TypeLangValue::Lang(LangSelection::Lang(common_lang_dir)));
                    }
                }
                Some(ValueShape::Graph { id }) => {
                    // Otherwise, if value is a graph object, prefer a mapping most
                    // appropriate for the particular value.
                    if has_index {
                        // If value contains an @index entry, append the values
                        // @graph@index and @graph@index@set to containers.
                        containers.push(Container::GraphIndex);
                        containers.push(Container::GraphIndexSet);
                    }

                    if id.is_some() {
                        // If value contains an @id entry, append the values @graph@id and
                        // @graph@id@set to containers.
                        containers.push(Container::GraphId);
                        containers.push(Container::GraphIdSet);
                    }

                    // Append the values @graph, @graph@set, and @set to containers.
                    containers.push(Container::Graph);
                    containers.push(Container::GraphSet);
                    containers.push(Container::Set);

                    if !has_index {
                        // If value does not contain an @index entry, append the values
                        // @graph@index and @graph@index@set to containers.
                        containers.push(Container::GraphIndex);
                        containers.push(Container::GraphIndexSet);
                    }

                    if id.is_none() {
                        // If the value does not contain an @id entry, append the values
                        // @graph@id and @graph@id@set to containers.
                        containers.push(Container::GraphId);
                        containers.push(Container::GraphIdSet);
                    }

                    // Append the values @index and @index@set to containers.
                    containers.push(Container::Index);
                    containers.push(Container::IndexSet);

                    type_lang_value = Some(TypeLangValue::Type(TypeSelection::Type(Type::Id)));
                }
                Some(ValueShape::Value(v)) => {
                    // If value is a value object:
                    if (v.direction().is_some() || v.language().is_some()) && !has_index {
                        type_lang_value = Some(TypeLangValue::Lang(LangSelection::Lang(Nullable::Some((v.language(), v.direction())))));
                        containers.push(Container::Language);
                        containers.push(Container::LanguageSet);
                    } else if let Some(ty) = v.typ() {
                        type_lang_value = Some(TypeLangValue::Type(TypeSelection::Type(ty.cloned())));
                    } else {
                        is_simple_value = v.direction().is_none() && v.language().is_none() && !has_index;
                    }

                    containers.push(Container::Set);
                }
                Some(ValueShape::Node { .. }) | None => {
                    // Otherwise, set type/language to @type and set type/language value
                    // to @id, and append @id, @id@set, @type, and @set@type, to containers.
                    type_lang_value = Some(TypeLangValue::Type(TypeSelection::Type(Type::Id)));
                    containers.push(Container::Id);
                    containers.push(Container::IdSet);
                    containers.push(Container::Type);
                    containers.push(Container::SetType);

                    containers.push(Container::Set);
                }
            }
        }

        containers.push(Container::None);

        if options.processing_mode != ProcessingMode::JsonLd1_0 && !has_index {
            containers.push(Container::Index);
            containers.push(Container::IndexSet);
        }

        if options.processing_mode != ProcessingMode::JsonLd1_0 && is_simple_value {
            containers.push(Container::Language);
            containers.push(Container::LanguageSet);
        }

        // If type/language value is @reverse, append @reverse to preferred values.
        let selection = if is_empty_list {
            Selection::Any
        } else {
            match type_lang_value {
                Some(TypeLangValue::Type(type_value)) => {
                    let mut selection: Vec<TypeSelection<N::Iri>> = Vec::new();

                    if type_value == TypeSelection::Reverse {
                        selection.push(TypeSelection::Reverse);
                    }

                    let mut has_id_type = false;
                    if let Some(id) = value_id
                        && (type_value == TypeSelection::Type(Type::Id) || type_value == TypeSelection::Reverse)
                    {
                        has_id_type = true;
                        let mut vocab = false;
                        if let Some(compacted_iri) = compact_iri(vocabulary, active_context, &id.clone().into_term(), true, false, options)?
                            && let Some(def) = active_context.get(&*compacted_iri)
                            && let Some(iri_mapping) = def.value()
                        {
                            vocab = iri_mapping == id;
                        }

                        if vocab {
                            selection.push(TypeSelection::Type(Type::Vocab));
                            selection.push(TypeSelection::Type(Type::Id));
                        } else {
                            selection.push(TypeSelection::Type(Type::Id));
                            selection.push(TypeSelection::Type(Type::Vocab));
                        }

                        selection.push(TypeSelection::Type(Type::None));
                    }

                    if !has_id_type {
                        selection.push(type_value);
                        selection.push(TypeSelection::Type(Type::None));
                    }

                    selection.push(TypeSelection::Any);

                    Selection::Type(selection)
                }
                Some(TypeLangValue::Lang(lang_value)) => {
                    let mut selection = vec![lang_value, LangSelection::Lang(Nullable::Some((None, None))), LangSelection::Any];

                    if let LangSelection::Lang(Nullable::Some((Some(_), Some(dir)))) = lang_value {
                        selection.push(LangSelection::Lang(Nullable::Some((None, Some(dir)))));
                    }

                    Selection::Lang(selection)
                }
                None => Selection::Lang(vec![
                    LangSelection::Lang(Nullable::Null),
                    LangSelection::Lang(Nullable::Some((None, None))),
                    LangSelection::Any,
                ]),
            }
        };

        if let Some(memo) = memo.as_deref_mut()
            && let Some(hit) = memo.get(&containers, &selection)
        {
            return Ok(hit);
        }

        let result = match entry.select(&containers, &selection) {
            Some(term) => Some(Arc::from(term.as_str())),
            // No term was selected. What follows does not read `value`
            // beyond whether it is present, which the memo holds fixed.
            None => compact_iri_fallback(vocabulary, active_context, var, !has_value, vocab, compact_iri_allowed)?,
        };

        if let Some(memo) = memo {
            memo.store(containers, selection, result.clone());
        }

        return Ok(result);
    }

    compact_iri_fallback(vocabulary, active_context, var, !has_value, vocab, compact_iri_allowed)
}

/// Tail of [`compact_iri_full`], reached when no term could be selected from the
/// inverse context.
///
/// Tries, in order: a suffix relative to the active context's `@vocab`, the
/// shortest compact IRI built from a prefix term, then either an IRI reference
/// relative to the base IRI (when `vocab` is false) or `var` written out in
/// full.
///
/// `no_value` is `true` when the caller passed no value; it only affects whether
/// a compact IRI may collide with an existing term definition. Reading the value
/// through this one flag is what lets [`compact_iri_full`] memoize across this
/// function.
///
/// `compact_iri_allowed` is `false` for an identifier compacted under
/// [`Options::identifiers_as_compact_iris`] set to `false`, which skips the
/// compact IRI step.
fn compact_iri_fallback<N>(
    vocabulary: &N,
    active_context: &Context<N::Iri, N::BlankId>,
    var: &Term<N::Iri, N::BlankId>,
    no_value: bool,
    vocab: bool,
    compact_iri_allowed: bool,
) -> Result<Option<Arc<str>>, IriConfusedWithPrefix>
where
    N: Vocabulary,
    N::Iri: Clone + Hash + Eq,
    N::BlankId: Clone + Hash + Eq,
{
    if vocab {
        // At this point, there is no simple term that var can be compacted to.
        // If vocab is true and active context has a vocabulary mapping:
        if let Some(vocab_mapping) = active_context.vocabulary() {
            // If var begins with the vocabulary mapping's value but is longer, then initialize
            // suffix to the substring of var that does not match. If suffix does not have a term
            // definition in active context, then return suffix.
            if let Some(suffix) = var.with(vocabulary).as_str().strip_prefix(vocab_mapping.with(vocabulary).as_str())
                && !suffix.is_empty()
                && active_context.get(suffix).is_none()
            {
                return Ok(Some(Arc::from(suffix)));
            }
        }
    }

    // The var could not be compacted using the active context's vocabulary mapping.
    // Try to create a compact IRI, unless the caller keeps identifiers out of
    // compact IRIs.
    if compact_iri_allowed && let Some(compact_iri) = shortest_compact_iri(vocabulary, active_context, var, no_value) {
        return Ok(Some(Arc::from(compact_iri)));
    }

    // To ensure that the IRI var is not confused with a compact IRI,
    // if the IRI scheme of var matches any term in active context with prefix flag set to true,
    // and var has no IRI authority (preceded by double-forward-slash (//),
    // an IRI confused with prefix error has been detected, and processing is aborted.
    //
    // The test below is broader than that: it looks only at whether the scheme
    // is a term of the active context, ignoring the term's `prefix` flag and
    // the absence of an authority component. The W3C compaction suite passes
    // either way, so the extra strictness has never been observed to matter.
    if let Some(iri) = var.as_iri()
        && let Some(iri) = vocabulary.iri(iri)
        && active_context.contains_term(iri.scheme())
    {
        return Err(IriConfusedWithPrefix);
    }

    // If vocab is false, transform var to a relative IRI reference using the
    // base IRI from active context, if it exists.
    if !vocab
        && let Some(base_iri) = active_context.base_iri()
        && let Some(iri) = var.as_iri()
    {
        let Some(iri) = vocabulary.iri(iri) else {
            return Ok(None);
        };
        let Some(base) = vocabulary.iri(base_iri) else {
            return Ok(None);
        };
        // Only an IRI under the base's scheme and authority is made relative.
        // RFC 3986 would write any other as a network-path reference
        // (`//host/path`), which resolves back to the same IRI but which other
        // processors never write: jsonld.js keeps such an IRI absolute.
        if iri.scheme() == base.scheme() && iri.authority() == base.authority() {
            let rel = iri.relative_to(&base);
            let s = rel.as_str();
            // RFC 3986 relativization yields "" when the target equals the base;
            // the W3C compaction test `compact#t0076` expects the last path segment
            // of the base instead. When the base itself ends in `/` that segment is
            // empty too, so fall back to "./" — which also resolves back to the
            // base — rather than emitting `"@id": ""`.
            let out = if s.is_empty() {
                match base.as_str().rsplit('/').next() {
                    Some(segment) if !segment.is_empty() => segment.to_string(),
                    _ => "./".to_string(),
                }
            } else {
                s.to_string()
            };
            return Ok(Some(Arc::from(disambiguate_keyword(out))));
        }
    }

    // Finally, return var as is.
    Ok(Some(Arc::from(var.with(vocabulary).to_string())))
}

/// The compact IRI step of IRI compaction: the shortest, then
/// lexicographically least, `prefix:suffix` a prefix term of `active_context`
/// makes of `var`, or `None` when no prefix term begins it.
///
/// A candidate that is itself a term is accepted only when that term's IRI
/// mapping is `var` and the caller passed no value (`no_value`).
fn shortest_compact_iri<N>(vocabulary: &N, active_context: &Context<N::Iri, N::BlankId>, var: &Term<N::Iri, N::BlankId>, no_value: bool) -> Option<String>
where
    N: Vocabulary,
    N::Iri: Clone + Hash + Eq,
    N::BlankId: Clone + Hash + Eq,
{
    // Initialize compact IRI to null. This variable will be used to store the
    // created compact IRI, if any.
    let mut compact_iri: Option<String> = None;
    let var_str = var.with(vocabulary).as_str();

    // Stack-inline scratch buffer reused across loop iterations. Allocates
    // only when the candidate exceeds the inline capacity. The accepted
    // winner is the only allocation paid per accept.
    let mut buf: SmallVec<[u8; 64]> = SmallVec::new();

    // Iterate only term definitions whose `prefix` flag is true, with their IRI
    // mappings (cached on the active context).
    for (key, iri_mapping) in active_context.prefix_terms() {
        let Some(suffix) = var_str.strip_prefix((**iri_mapping).with(vocabulary).as_str()) else {
            continue;
        };
        if suffix.is_empty() {
            continue;
        }

        let key_str = key.as_str();
        let candidate_len = key_str.len() + 1 + suffix.len();

        // Cheap precondition: candidate must beat current best by (length, lex)
        // before we pay for materialization or the term-definition lookup.
        if let Some(current) = compact_iri.as_deref()
            && !candidate_beats(key_str, suffix, candidate_len, current)
        {
            continue;
        }

        // Build the candidate into the scratch buffer (no heap alloc when
        // the total fits in the inline capacity).
        buf.clear();
        buf.reserve(candidate_len);
        buf.extend_from_slice(key_str.as_bytes());
        buf.push(b':');
        buf.extend_from_slice(suffix.as_bytes());
        // SAFETY: `key_str` and `suffix` are `&str`, and ':' is ASCII, so
        // the concatenated bytes are valid UTF-8.
        let candidate_str: &str = unsafe { std::str::from_utf8_unchecked(&buf) };

        // If candidate has a term definition in active context, accept it
        // only when that definition's IRI mapping equals `var` and the
        // caller did not pass a `value`.
        let candidate_def = active_context.get(candidate_str);
        let definition_ok = match candidate_def {
            None => true,
            Some(def) => def.value() == Some(var) && no_value,
        };
        if definition_ok {
            compact_iri = Some(candidate_str.to_owned());
        }
    }

    compact_iri
}

/// Prefixes `./` to a relative IRI reference that would otherwise be read back
/// as a keyword.
///
/// A relative reference such as `@foo` is keyword-like but is not a keyword, so
/// re-expanding it would silently drop the entry. `./@foo` resolves to the same
/// IRI while staying a plain reference. Real keywords are left alone, since
/// nothing else can relativize to one.
fn disambiguate_keyword(s: String) -> String {
    if is_keyword_like(&s) && !is_keyword(&s) { "./".to_string() + &s } else { s }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::{
        CompactFragment,
        test_fixtures::{VALUE_CONTEXT, expanded_object, iri, iri_term, json, processed_context},
    };
    use jsonld_core::{
        Id,
        NoLoader,
        ValidId,
        context::{MAX_ENTRIES, MAX_REMEMBERED_BYTES, NormalTermDefinition},
    };
    use jstrict::UnorderedPartialEq;
    use rdfx::{
        BlankIdBuf,
        IriBuf,
        vocabulary::{no_vocabulary, no_vocabulary_mut},
    };

    /// The default options with identifiers kept out of compact IRIs.
    fn identifiers_whole() -> Options {
        Options {
            identifiers_as_compact_iris: false,
            ..Options::default()
        }
    }

    /// An identifier a prefix term begins becomes a compact IRI under the
    /// default options and stays whole under [`identifiers_whole`], whichever
    /// of the two runs fills the context's compact-IRI cache first.
    #[tokio::test]
    async fn an_identifier_a_prefix_begins_stays_whole_only_when_identifiers_are_kept_out_of_compact_iris() {
        let id = iri_term("https://example.com/v1");
        let specified = (Options::default(), "ex:v1");
        let whole = (identifiers_whole(), "https://example.com/v1");

        for runs in [[specified, whole], [whole, specified]] {
            let context = processed_context(VALUE_CONTEXT).await;
            for (options, expected) in runs {
                let compacted = compact_iri(no_vocabulary(), &context, &id, false, false, options).unwrap();
                assert_eq!(compacted.as_deref(), Some(expected), "{options:?}");
            }
        }
    }

    /// A name is compacted with `vocab` true, which the option leaves alone.
    #[tokio::test]
    async fn a_name_a_prefix_begins_becomes_a_compact_iri_when_identifiers_are_kept_out_of_compact_iris() {
        let context = processed_context(VALUE_CONTEXT).await;
        let name = iri_term("https://example.com/speed");

        let compacted = compact_iri(no_vocabulary(), &context, &name, true, false, identifiers_whole()).unwrap();

        assert_eq!(compacted.as_deref(), Some("ex:speed"));
    }

    /// `x` is a prefix for `urn:x:`, and `urn`, the identifier's scheme, is a
    /// term: written whole, `urn:x:1` would be read back through `urn`.
    #[tokio::test]
    async fn an_identifier_whose_scheme_is_a_term_is_refused_when_kept_out_of_compact_iris() {
        let context = processed_context(r#"{ "urn": "https://example.com/urn", "x": "urn:x:" }"#).await;
        let id = iri_term("urn:x:1");

        let specified = compact_iri(no_vocabulary(), &context, &id, false, false, Options::default()).unwrap();
        let whole = compact_iri(no_vocabulary(), &context, &id, false, false, identifiers_whole());

        assert_eq!(specified.as_deref(), Some("x:1"));
        assert!(whole.is_err(), "{whole:?}");
    }

    /// The compact IRI step comes before the base IRI step, so only an
    /// identifier kept out of compact IRIs reaches the base.
    #[tokio::test]
    async fn an_identifier_kept_out_of_compact_iris_is_still_made_relative_to_the_base() {
        let mut context = processed_context(VALUE_CONTEXT).await;
        context.set_base_iri(Some(iri("https://example.com/base/")));
        let id = iri_term("https://example.com/base/node");

        let specified = compact_iri(no_vocabulary(), &context, &id, false, false, Options::default()).unwrap();
        let whole = compact_iri(no_vocabulary(), &context, &id, false, false, identifiers_whole()).unwrap();

        assert_eq!(specified.as_deref(), Some("ex:base/node"));
        assert_eq!(whole.as_deref(), Some("node"));
    }

    /// Through the whole algorithm, a node `@id`, the value of the
    /// `@id`-typed term `object` and a node reference are identifiers, while
    /// the key `ex:owner`, the `@type` value and the value of the
    /// `@vocab`-typed term `objectVocab` are names.
    #[tokio::test]
    async fn a_document_compacted_with_identifiers_kept_out_of_compact_iris_writes_only_names_as_compact_iris() {
        let context = processed_context(VALUE_CONTEXT).await;
        let document = expanded_object(
            r#"{
                "@id": "https://example.com/b1",
                "@type": ["https://example.com/Car"],
                "https://example.com/object": [{ "@id": "https://example.com/p1" }],
                "https://example.com/objectVocab": [{ "@id": "https://example.com/Red" }],
                "https://example.com/owner": [{ "@id": "https://example.com/p2" }]
            }"#,
        );
        let specified = r#"{
            "id": "ex:b1",
            "type": "ex:Car",
            "object": "ex:p1",
            "objectVocab": "ex:Red",
            "ex:owner": { "id": "ex:p2" }
        }"#;
        let whole = r#"{
            "id": "https://example.com/b1",
            "type": "ex:Car",
            "object": "https://example.com/p1",
            "objectVocab": "ex:Red",
            "ex:owner": { "id": "https://example.com/p2" }
        }"#;

        for (options, expected) in [(Options::default(), specified), (identifiers_whole(), whole)] {
            let compacted = document
                .compact_fragment_full(no_vocabulary_mut(), &context, &context, None, &NoLoader, options, &mut ())
                .await
                .unwrap();
            assert!(compacted.unordered_eq(&json(expected)), "{options:?}: {compacted:?}");
        }
    }

    /// One processed context compacted under 1.1 and then 1.0: the
    /// per-context compact-IRI cache must not serve the 1.1 result to the
    /// 1.0 run (selection is mode-dependent — an `@index` container term is
    /// eligible for an index-less value in 1.1 only).
    #[test]
    fn compact_iri_cache_distinguishes_processing_modes() {
        let iri = IriBuf::new("http://example.com/t".to_string()).unwrap();
        let term = Term::<IriBuf, BlankIdBuf>::Id(Id::Valid(ValidId::Iri(iri)));

        let mut context: Context<IriBuf, BlankIdBuf> = Context::new(None);
        context.set_normal(
            "t".into(),
            Some(NormalTermDefinition {
                value: Some(Arc::new(term.clone())),
                container: Container::Index,
                ..Default::default()
            }),
        );

        let options_1_1 = Options {
            processing_mode: ProcessingMode::JsonLd1_1,
            ..Default::default()
        };
        let options_1_0 = Options {
            processing_mode: ProcessingMode::JsonLd1_0,
            ..Default::default()
        };

        let compacted_1_1 = compact_iri(no_vocabulary(), &context, &term, true, false, options_1_1).unwrap();
        let compacted_1_0 = compact_iri(no_vocabulary(), &context, &term, true, false, options_1_0).unwrap();

        assert_eq!(compacted_1_1.as_deref(), Some("t"));
        assert_eq!(compacted_1_0.as_deref(), Some("http://example.com/t"));
    }

    #[test]
    fn compacting_more_distinct_terms_than_the_cap_leaves_the_memo_at_the_cap() {
        let context: Context<IriBuf, BlankIdBuf> = Context::new(None);
        let term_for = |i: usize| {
            let iri = IriBuf::new(format!("http://example.com/t/{i}")).unwrap();
            Term::<IriBuf, BlankIdBuf>::Id(Id::Valid(ValidId::Iri(iri)))
        };

        for i in 0..2 * MAX_ENTRIES {
            compact_iri(no_vocabulary(), &context, &term_for(i), true, false, Options::default()).unwrap();
        }

        let cached = context.compact_iri_cache().len();
        assert!(cached > 0 && cached <= MAX_ENTRIES, "memo holds {cached} entries");
        let recompacted = compact_iri(no_vocabulary(), &context, &term_for(0), true, false, Options::default()).unwrap();
        assert_eq!(recompacted.as_deref(), Some("http://example.com/t/0"));
    }

    #[test]
    fn a_long_iri_is_compacted_without_being_remembered() {
        let context: Context<IriBuf, BlankIdBuf> = Context::new(None);
        let scheme = "http://example.com/";
        for (length, remembered) in [(MAX_REMEMBERED_BYTES, 1), (MAX_REMEMBERED_BYTES + 1, 1), (1 << 20, 1)] {
            let iri = format!("{scheme}{}", "a".repeat(length - scheme.len()));
            let term = Term::<IriBuf, BlankIdBuf>::Id(Id::Valid(ValidId::Iri(IriBuf::new(iri.clone()).unwrap())));
            let compacted = compact_iri(no_vocabulary(), &context, &term, true, false, Options::default()).unwrap();
            assert_eq!(compacted.as_deref(), Some(iri.as_str()));
            assert_eq!(context.compact_iri_cache().len(), remembered, "{length} bytes");
        }
    }

    /// Relativizing an IRI equal to a base ending in `/` must not produce
    /// the empty string.
    #[test]
    fn relativization_of_base_with_trailing_slash_is_not_empty() {
        let base = IriBuf::new("http://example.com/dir/".to_string()).unwrap();
        let iri = IriBuf::new("http://example.com/dir/".to_string()).unwrap();
        let term = Term::<IriBuf, BlankIdBuf>::Id(Id::Valid(ValidId::Iri(iri)));

        let mut context: Context<IriBuf, BlankIdBuf> = Context::new(None);
        context.set_base_iri(Some(base));

        let compacted = compact_iri(no_vocabulary(), &context, &term, false, false, Options::default()).unwrap();
        assert_eq!(compacted.as_deref(), Some("./"));
    }

    /// An IRI is made relative to the base only under the base's scheme and
    /// authority, port included; any other stays absolute, where RFC 3986
    /// would write a network-path reference.
    #[test]
    fn only_an_iri_under_the_base_authority_is_made_relative() {
        let mut context: Context<IriBuf, BlankIdBuf> = Context::new(None);
        context.set_base_iri(Some(IriBuf::new("http://example.com/base/".to_string()).unwrap()));

        for (iri, compacted) in [
            ("http://example.com/base/node", "node"),
            ("http://example.com/other/node", "../other/node"),
            ("http://example.net/base/node", "http://example.net/base/node"),
            ("http://example.community/base/node", "http://example.community/base/node"),
            ("http://example.com:8080/base/node", "http://example.com:8080/base/node"),
            ("https://example.com/base/node", "https://example.com/base/node"),
        ] {
            let term = Term::<IriBuf, BlankIdBuf>::Id(Id::Valid(ValidId::Iri(IriBuf::new(iri.to_string()).unwrap())));
            let result = compact_iri(no_vocabulary(), &context, &term, false, false, Options::default()).unwrap();
            assert_eq!(result.as_deref(), Some(compacted), "{iri}");
        }
    }

    /// Keywords compact to the aliases the context defines for them, and to
    /// their own spelling when it defines none.
    #[tokio::test]
    async fn keyword_alias_returns_the_alias_or_the_keyword() {
        let context = crate::test_fixtures::processed_context(
            r#"{ "id": "@id", "type": "@type", "value": "@value", "list": "@list", "lang": "@language", "json": "@json" }"#,
        )
        .await;

        let cases = [
            (Keyword::Id, "id"),
            (Keyword::Type, "type"),
            (Keyword::Value, "value"),
            (Keyword::List, "list"),
            (Keyword::Language, "lang"),
            (Keyword::Json, "json"),
            (Keyword::Direction, "@direction"),
            (Keyword::Index, "@index"),
        ];
        for (keyword, alias) in cases {
            assert_eq!(keyword_alias(no_vocabulary(), &context, Options::default(), keyword), alias, "{keyword:?}");
        }
    }
}
