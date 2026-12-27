#![allow(clippy::unwrap_used, clippy::expect_used)]
//! A context shares its memoisation caches with its clones until one of them
//! changes. The one that changes leaves the caches to the others, filled or
//! still empty, so neither reads what was computed for the other: a context
//! processed over another starts as a clone of it, which is how the previous
//! context a non-propagated context keeps comes to share caches with it.
use iri_rs::IriBuf;
use jsonld::{
    Context,
    Id,
    NoLoader,
    ProcessingMode,
    Term,
    ValidId,
    context::{CACHED_KEYWORDS, KeywordAliases, MAX_REMEMBERED_BYTES},
    context_processing::{
        Process,
        algorithm::{Action, expand_property_key},
    },
    syntax::{Keyword, Parse, TryFromJson, Value},
};
use rdfx::vocabulary::no_vocabulary_mut;

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread().build().unwrap()
}

/// `context` processed over `active`.
fn processed_over(context: &str, active: &Context<IriBuf>) -> Context<IriBuf> {
    let (json, _) = Value::parse_str(context).unwrap();
    let context = jsonld::syntax::context::Context::try_from_json(&json).unwrap();
    runtime()
        .block_on(context.process_full(no_vocabulary_mut(), active, &NoLoader, None, jsonld::context_processing::Options::default(), ()))
        .unwrap()
        .into_processed()
}

/// The IRI `key` expands to as a property key under `context`, if it expands
/// to one.
fn key_iri(context: &Context<IriBuf>, key: &str) -> Option<String> {
    let term = expand_property_key(no_vocabulary_mut(), context, key, Action::Keep).unwrap()?;
    match &*term {
        Term::Id(Id::Valid(id)) => Some(id.to_string()),
        Term::Id(Id::Invalid(_)) | Term::Null | Term::Keyword(_) => None,
    }
}

/// The keyword aliases of the cached keywords, `@id` aliased as `id_alias`.
fn aliases(id_alias: &str) -> KeywordAliases {
    let mut aliases = CACHED_KEYWORDS.map(|keyword| Box::<str>::from(keyword.into_str()));
    aliases[0] = Box::from(id_alias);
    KeywordAliases::new(aliases)
}

#[test]
fn a_context_processed_over_another_leaves_it_none_of_its_term_resolutions() {
    let initial = Context::new(None);
    let processed = processed_over(r#"{"speed": "http://example.org/speed"}"#, &initial);

    assert_eq!(key_iri(&processed, "speed").as_deref(), Some("http://example.org/speed"));
    assert_eq!(key_iri(&initial, "speed"), None);
}

#[test]
fn a_context_processed_over_another_leaves_it_none_of_its_prefixes() {
    let initial = Context::new(None);
    let processed = processed_over(r#"{"ex": "http://example.org/"}"#, &initial);

    assert_eq!(processed.prefix_terms().len(), 1);
    assert_eq!(initial.prefix_terms(), []);
}

#[test]
fn a_context_processed_over_another_leaves_it_none_of_its_inverse_context() {
    let initial = Context::new(None);
    let processed = processed_over(r#"{"speed": "http://example.org/speed"}"#, &initial);
    let speed = Term::Id(Id::Valid(ValidId::Iri(IriBuf::new("http://example.org/speed".to_owned()).unwrap())));

    assert!(processed.inverse().contains(&speed));
    assert!(!initial.inverse().contains(&speed));
}

#[test]
fn a_context_processed_over_another_leaves_it_none_of_its_keyword_aliases() {
    let initial = Context::new(None);
    let processed = processed_over(r#"{"id": "@id"}"#, &initial);

    let processed_alias = processed.keyword_aliases_or_init(ProcessingMode::JsonLd1_1, || aliases("id"));
    assert_eq!(processed_alias.get(Keyword::Id), "id");
    let initial_alias = initial.keyword_aliases_or_init(ProcessingMode::JsonLd1_1, || aliases("@id"));
    assert_eq!(initial_alias.get(Keyword::Id), "@id");
}

/// JSON-LD 1.0 lets any term definition expand a compact IRI; JSON-LD 1.1
/// only a prefix, which `ex` is not, its IRI ending in no `/`, `#` or other
/// gen-delim character (Create Term Definition step 14.2.4).
#[test]
fn a_clone_switched_to_json_ld_1_0_leaves_the_original_its_own_term_resolutions() {
    let original = processed_over(r#"{"ex": "http://example.org/ns"}"#, &Context::new(None));
    let mut json_ld_1_0 = original.clone();
    json_ld_1_0.set_processing_mode(ProcessingMode::JsonLd1_0);

    assert_eq!(key_iri(&json_ld_1_0, "ex:t").as_deref(), Some("http://example.org/nst"));
    assert_eq!(key_iri(&original, "ex:t").as_deref(), Some("ex:t"));
}

/// A clone that does not change keeps sharing what its original computed.
#[test]
fn an_unchanged_clone_shares_the_term_resolutions_of_its_original() {
    let original = processed_over(r#"{"speed": "http://example.org/speed"}"#, &Context::new(None));
    let clone = original.clone();

    key_iri(&original, "speed");

    assert_eq!(clone.term_resolution_cache().len(), 1);
}

/// The cache is bounded by its entries, so each of them is bounded too: a document
/// of long keys would otherwise stay in memory as long as its context does.
#[test]
fn a_long_key_is_expanded_without_being_remembered() {
    let context = processed_over(r#"{"@vocab": "http://example.org/"}"#, &Context::new(None));

    for length in [MAX_REMEMBERED_BYTES + 1, 1 << 20] {
        let key = "a".repeat(length);
        assert_eq!(key_iri(&context, &key), Some(format!("http://example.org/{key}")));
        assert!(context.term_resolution_cache().is_empty(), "{length} bytes");
    }
    key_iri(&context, &"a".repeat(MAX_REMEMBERED_BYTES));
    assert_eq!(context.term_resolution_cache().len(), 1);
}
