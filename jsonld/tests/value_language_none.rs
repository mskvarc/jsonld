#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! `@none` means no language only as a key of a language map, step 13.7.4.2.4
//! of the [expansion algorithm][1]. As the `@language` of a value object it is
//! a string like any other: step 13.4.8.2 keeps it, with a warning that it is
//! not a well-formed BCP 47 tag.
//!
//! The other algorithms treat it as the language tag it is. [Value
//! compaction][2] keeps the value object, since `@none` matches neither a
//! language mapping nor the default language. [Compaction][3] into a language
//! map writes the value under its `@language`, the key `@none`, which reads
//! back as no language. [Object to RDF conversion][4] drops a literal whose
//! language tag is not well-formed.
//!
//! [1]: https://www.w3.org/TR/json-ld11-api/#expansion-algorithm
//! [2]: https://www.w3.org/TR/json-ld11-api/#value-compaction
//! [3]: https://www.w3.org/TR/json-ld11-api/#compaction-algorithm
//! [4]: https://www.w3.org/TR/json-ld11-api/#object-to-rdf-conversion
use jsonld::{
    BlankIdBuf,
    ExpandedDocument,
    JsonLdProcessor,
    NoLoader,
    Options,
    RemoteContextReference,
    RemoteDocument,
    TryFromJson,
    context_processing,
    expansion,
    rdfx::{generator, vocabulary::no_vocabulary_mut},
    syntax::{Parse, TryFromJson as _, Value, context::Context},
    warning::Handler,
};

/// A value object tagged `@none`, under a term with no language mapping.
const TAGGED_NONE: &str = r#"{"@context": {"p": "http://example.org/p"}, "@id": "http://example.org/s", "p": {"@value": "x", "@language": "@none"}}"#;

fn json(text: &str) -> Value {
    Value::parse_str(text).unwrap().0
}

fn document(text: &str) -> RemoteDocument {
    RemoteDocument::new(None, None, json(text))
}

/// Collects the expansion warnings, and ignores those of context processing.
#[derive(Default)]
struct ExpansionWarnings(Vec<expansion::Warning<BlankIdBuf>>);

impl<N> Handler<N, expansion::Warning<BlankIdBuf>> for ExpansionWarnings {
    fn handle(&mut self, _vocabulary: &N, warning: expansion::Warning<BlankIdBuf>) {
        self.0.push(warning);
    }
}

impl<N> Handler<N, context_processing::Warning> for ExpansionWarnings {
    fn handle(&mut self, _vocabulary: &N, _warning: context_processing::Warning) {}
}

/// The value of `p` in `input` compacted under the context written as
/// `context`.
async fn compacted_p(input: &str, context: &str) -> Value {
    let context = Context::try_from_json(&json(context)).unwrap();
    let context = RemoteContextReference::Loaded(RemoteDocument::new(None, None, context));
    let compacted = document(input).compact(context, &NoLoader).await.unwrap();
    let Value::Object(object) = compacted else {
        panic!("expected an object, got {compacted:?}");
    };
    object.get("p").next().cloned().unwrap()
}

#[tokio::test]
async fn a_value_object_keeps_the_language_none_with_a_warning() {
    let mut warnings = ExpansionWarnings::default();
    let expanded = document(TAGGED_NONE)
        .expand_full(no_vocabulary_mut(), &NoLoader, Options::default(), &mut warnings)
        .await
        .unwrap();
    let expected = ExpandedDocument::try_from_json_in(
        no_vocabulary_mut(),
        json(r#"[{"@id": "http://example.org/s", "http://example.org/p": [{"@value": "x", "@language": "@none"}]}]"#),
    )
    .unwrap();
    assert!(expanded == expected, "expanded to\n{expanded:?}");
    assert!(
        matches!(warnings.0.as_slice(), [expansion::Warning::MalformedLanguageTag(tag, _)] if tag == "@none"),
        "warnings: {:?}",
        warnings.0
    );
}

#[tokio::test]
async fn a_language_map_key_none_still_means_no_language() {
    let expanded = document(r#"{"@context": {"p": {"@id": "http://example.org/p", "@container": "@language"}}, "p": {"@none": "x", "en": "y"}}"#)
        .expand(&NoLoader)
        .await
        .unwrap();
    let expected = ExpandedDocument::try_from_json_in(
        no_vocabulary_mut(),
        json(r#"[{"http://example.org/p": [{"@value": "x"}, {"@value": "y", "@language": "en"}]}]"#),
    )
    .unwrap();
    assert!(expanded == expected, "expanded to\n{expanded:?}");
}

#[tokio::test]
async fn compaction_keeps_the_language_none_of_a_value_object() {
    let p = compacted_p(TAGGED_NONE, r#"{"p": "http://example.org/p"}"#).await;
    assert_eq!(p, json(r#"{"@value": "x", "@language": "@none"}"#));
}

#[tokio::test]
async fn compaction_under_a_default_language_keeps_the_language_none() {
    let p = compacted_p(TAGGED_NONE, r#"{"@language": "en", "p": "http://example.org/p"}"#).await;
    assert_eq!(p, json(r#"{"@value": "x", "@language": "@none"}"#));
}

/// Compaction takes the map key from the value's `@language`, and the key
/// `@none` expands back to a value with no language.
#[tokio::test]
async fn compaction_into_a_language_map_writes_the_language_none_under_the_none_key() {
    let p = compacted_p(TAGGED_NONE, r#"{"p": {"@id": "http://example.org/p", "@container": "@language"}}"#).await;
    assert_eq!(p, json(r#"{"@none": "x"}"#));
}

#[tokio::test]
async fn rdf_conversion_drops_a_literal_tagged_none() {
    let mut tagged_none = document(TAGGED_NONE).to_rdf(generator::Blank::new(), &NoLoader).await.unwrap();
    assert_eq!(tagged_none.quads().count(), 0);

    let tagged_en = TAGGED_NONE.replace(r#""@none""#, r#""en""#);
    let mut tagged_en = document(&tagged_en).to_rdf(generator::Blank::new(), &NoLoader).await.unwrap();
    assert_eq!(tagged_en.quads().count(), 1);
}
