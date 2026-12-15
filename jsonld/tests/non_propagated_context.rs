#![allow(clippy::unwrap_used, clippy::expect_used)]
//! A context that does not propagate applies to the node object whose
//! `@context` it is and is rolled back on every node object below it (JSON-LD
//! 1.1 section 4.1.9, steps 7 and 9 of the [expansion algorithm][1]). A context
//! a caller processed out of a document is the document's own context when it
//! is expanded with `expand_slice_in_document_context`, and an initial active
//! context, rolled back at the top level already, with `expand_slice`.
//!
//! [1]: https://www.w3.org/TR/json-ld11-api/#expansion-algorithm
use iri_rs::IriBuf;
use jsonld::{
    Expand,
    ExpandedDocument,
    NoLoader,
    TryFromJson as _,
    context_processing::Process,
    expansion::{Context, Options, expand_slice, expand_slice_in_document_context},
    syntax::{Parse, TryFromJson, Value},
};
use rdfx::vocabulary::no_vocabulary_mut;

/// A context defining `t` that does not propagate.
const NOT_PROPAGATED: &str = r#"{"@propagate": false, "t": "http://example.org/t"}"#;

/// A node object writing `t` at the top level and in the node object below.
const NESTED: &str = r#"{"t": {"t": "value"}}"#;

/// [`NESTED`] expanded with [`NOT_PROPAGATED`] as its own `@context`: the node
/// object below is rolled back to the empty initial context, where `t` is no
/// term, so it keeps no entry.
const NESTED_EXPANDED: &str = r#"[{"http://example.org/t": [{}]}]"#;

fn json(text: &str) -> Value {
    Value::parse_str(text).unwrap().0
}

fn expanded_form(text: &str) -> ExpandedDocument {
    ExpandedDocument::try_from_json_in(no_vocabulary_mut(), json(text)).unwrap()
}

/// [`NOT_PROPAGATED`] processed over the empty initial context.
async fn not_propagated() -> Context<IriBuf> {
    let context = jsonld::syntax::context::Context::try_from_json(&json(NOT_PROPAGATED)).unwrap();
    context
        .process_full(
            no_vocabulary_mut(),
            &Context::new(None),
            &NoLoader,
            None,
            jsonld::context_processing::Options::default(),
            (),
        )
        .await
        .unwrap()
        .into_processed()
}

#[tokio::test]
async fn a_node_object_below_a_context_that_does_not_propagate_reads_none_of_its_terms() {
    let document = json(&format!(r#"{{"@context": {NOT_PROPAGATED}, "t": {{"t": "value"}}}}"#));

    assert_eq!(document.expand(&NoLoader).await.unwrap(), expanded_form(NESTED_EXPANDED));
}

#[tokio::test]
async fn a_document_context_applies_to_the_top_level_node_object_and_is_rolled_back_below() {
    let expanded = expand_slice_in_document_context(
        NESTED.as_bytes(),
        no_vocabulary_mut(),
        not_propagated().await,
        None,
        &NoLoader,
        Options::default(),
        (),
    )
    .await
    .unwrap();

    assert_eq!(expanded, expanded_form(NESTED_EXPANDED));
}

/// The top-level node object is rolled back to the empty initial context,
/// where it keeps no entry, and an empty node object at the top level expands
/// to nothing (Expansion algorithm step 19.1).
#[tokio::test]
async fn an_initial_context_that_does_not_propagate_is_rolled_back_at_the_top_level() {
    let expanded = expand_slice(
        NESTED.as_bytes(),
        no_vocabulary_mut(),
        not_propagated().await,
        None,
        &NoLoader,
        Options::default(),
        (),
    )
    .await
    .unwrap();

    assert_eq!(expanded, expanded_form("[]"));
}

#[tokio::test]
async fn each_top_level_node_object_of_an_array_reads_a_document_context_as_its_own() {
    let nodes = [r#""@id": "http://example.org/a", "t": {"t": 1}"#, r#""@id": "http://example.org/b", "t": 2"#];
    let bare = format!("[{}]", nodes.map(|node| format!("{{{node}}}")).join(","));
    let written = format!("[{}]", nodes.map(|node| format!(r#"{{"@context": {NOT_PROPAGATED}, {node}}}"#)).join(","));

    let expanded = expand_slice_in_document_context(
        bare.as_bytes(),
        no_vocabulary_mut(),
        not_propagated().await,
        None,
        &NoLoader,
        Options::default(),
        (),
    )
    .await
    .unwrap();

    assert_eq!(expanded, json(&written).expand(&NoLoader).await.unwrap());
}
