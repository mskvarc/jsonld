#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! A remote context is processed against the URL its document was finally read
//! from, after redirects ([JSON-LD 1.1 API §4.1.2, step 5.2.6][1]: "the
//! documentUrl of context document for base URL"), so its relative `@context`
//! and `@import` references resolve next to it, and not next to the URL that
//! named it.
//!
//! The loader here serves the context named `http://example.com/moved.jsonld`
//! from `http://example.org/dir/context.jsonld`, as a redirect would. Beside the
//! URL that named it sit decoys, which a reference resolved against the wrong
//! base would load instead.
//!
//! A remote context's own `@base` entry is ignored (step 5.7), wherever the
//! remote context is named: in a document's `@context`, in an HTTP `Link`
//! header or as `expandContext`. A context held in memory is a local one,
//! whose `@base` applies.
//!
//! A compaction context is provided locally even when it is named by URL, as
//! the JSON-LD test suite presumes: the compacted document embeds its content
//! as its `@context`. Its references therefore resolve against the input, and
//! its `@base` applies, as those of a context held in memory do.
//!
//! [1]: https://www.w3.org/TR/json-ld11-api/#context-processing-algorithm
use iri_rs::IriBuf;
use jsonld::{
    HashSet,
    JsonLdProcessor,
    Options,
    RemoteContextReference,
    RemoteDocument,
    rdfx::vocabulary::no_vocabulary_mut,
    syntax::{Parse, TryFromJson, Value, context::Context},
};
use std::collections::HashMap;

/// The context a redirect moved: named here, read from [`FINAL`].
const MOVED: &str = "http://example.com/moved.jsonld";

/// Where [`MOVED`] was finally read from.
const FINAL: &str = "http://example.org/dir/context.jsonld";

/// The IRI `t` expands to under the context [`FINAL`] references.
const T: &str = "http://example.org/terms#t";

/// The IRI `u` expands to under the context [`FINAL`] imports.
const U: &str = "http://example.org/terms#u";

/// A context document read from a URL other than the one it was asked for.
const CONTEXT: &str = r#"{"@context": ["terms.jsonld", {"@version": 1.1, "@import": "imported.jsonld"}]}"#;

/// A remote context that declares an `@base`.
const BASED: &str = "http://example.com/based.jsonld";

/// The `@context` of [`BASED`], whose `@base` only a local context applies.
const BASED_CONTEXT: &str = r#"{"@base": "http://example.net/base/", "t": "http://example.org/terms#t"}"#;

/// Where the documents that name [`BASED`] are read from.
const INPUT: &str = "http://example.com/dir/input.jsonld";

/// A context that references `terms.jsonld`, which has no neighbour of that
/// name.
const RELATIVE: &str = "http://example.net/ctx/relative.jsonld";

fn iri(value: &str) -> IriBuf {
    IriBuf::new(value.to_owned()).unwrap()
}

fn json(text: &str) -> Value {
    Value::parse_str(text).unwrap().0
}

/// Serves `requested` with `body`, as read from `url`.
fn entry(requested: &str, url: Option<&str>, body: &str) -> (IriBuf, RemoteDocument) {
    (iri(requested), RemoteDocument::new(url.map(iri), None, json(body)))
}

fn loader() -> HashMap<IriBuf, RemoteDocument> {
    HashMap::from([
        entry(MOVED, Some(FINAL), CONTEXT),
        entry(
            "http://example.org/dir/terms.jsonld",
            Some("http://example.org/dir/terms.jsonld"),
            &format!(r#"{{"@context": {{"t": "{T}"}}}}"#),
        ),
        entry(
            "http://example.org/dir/imported.jsonld",
            Some("http://example.org/dir/imported.jsonld"),
            &format!(r#"{{"@context": {{"u": "{U}"}}}}"#),
        ),
        entry(
            "http://example.com/terms.jsonld",
            Some("http://example.com/terms.jsonld"),
            r#"{"@context": {"t": "http://example.com/decoy#t"}}"#,
        ),
        entry(
            "http://example.com/imported.jsonld",
            Some("http://example.com/imported.jsonld"),
            r#"{"@context": {"u": "http://example.com/decoy#u"}}"#,
        ),
        entry(BASED, Some(BASED), &format!(r#"{{"@context": {BASED_CONTEXT}}}"#)),
        entry(RELATIVE, Some(RELATIVE), r#"{"@context": "terms.jsonld"}"#),
    ])
}

/// The `@id` of the first node of `input`, expanded under `options`.
async fn expanded_id(input: &RemoteDocument, options: Options) -> String {
    let expanded = input.expand_with_using(no_vocabulary_mut(), &loader(), options).await.unwrap();
    let node = expanded.iter().find_map(|object| object.as_node()).unwrap();
    node.as_str().unwrap().to_owned()
}

/// The `@id` of `input` compacted under `context`.
async fn compacted_id(input: &RemoteDocument, context: RemoteContextReference) -> String {
    let compacted = input.compact_with(no_vocabulary_mut(), context, &loader()).await.unwrap();
    let Value::Object(object) = compacted else {
        panic!("expected an object, got {compacted:?}");
    };
    object.get("@id").next().and_then(Value::as_str).unwrap().to_owned()
}

/// [`BASED_CONTEXT`], held in memory.
fn based_in_memory() -> RemoteContextReference {
    let context = Context::try_from_json(&json(BASED_CONTEXT)).unwrap();
    RemoteContextReference::Loaded(RemoteDocument::new(None, None, context))
}

/// The properties of every node of `input`, expanded under `options`.
async fn expanded_properties(input: &RemoteDocument, options: Options) -> Vec<String> {
    let expanded = input.expand_with_using(no_vocabulary_mut(), &loader(), options).await.unwrap();
    let mut properties: Vec<String> = expanded
        .iter()
        .flat_map(|object| object.as_node().into_iter())
        .flat_map(|node| node.properties().iter().map(|(property, _)| property.as_str().to_owned()))
        .collect();
    properties.sort();
    properties
}

/// A document read from `url`.
fn document(url: &str, body: &str) -> RemoteDocument {
    RemoteDocument::new(Some(iri(url)), None, json(body))
}

#[tokio::test]
async fn a_redirected_context_resolves_its_references_against_its_final_url() {
    let input = document(
        "http://example.com/input.jsonld",
        &format!(r#"{{"@context": "{MOVED}", "@id": "http://example.com/n", "t": "a", "u": "b"}}"#),
    );
    assert_eq!(expanded_properties(&input, Options::default()).await, [T, U]);
}

/// Step 5.2.4 reuses the document dereferenced first, and with it the URL it
/// was read from: the third entry processes the moved context again.
#[tokio::test]
async fn a_redirected_context_named_again_keeps_its_final_url() {
    let input = document(
        "http://example.com/input.jsonld",
        &format!(r#"{{"@context": ["{MOVED}", {{"t": "http://example.com/other#t"}}, "{MOVED}"], "@id": "http://example.com/n", "t": "a"}}"#),
    );
    assert_eq!(expanded_properties(&input, Options::default()).await, [T]);
}

/// A loader that reports no URL read the document from the one it was asked
/// for.
#[tokio::test]
async fn a_context_read_from_no_reported_url_resolves_against_the_one_asked_for() {
    let bare = "http://example.org/dir/bare.jsonld";
    let input = document(
        "http://example.com/input.jsonld",
        &format!(r#"{{"@context": "{bare}", "@id": "http://example.com/n", "t": "a"}}"#),
    );
    let mut loader = loader();
    loader.extend([entry(bare, None, r#"{"@context": "terms.jsonld"}"#)]);
    let expanded = input.expand_with_using(no_vocabulary_mut(), &loader, Options::default()).await.unwrap();
    let property = expanded
        .iter()
        .find_map(|object| object.as_node())
        .and_then(|node| node.properties().iter().next().map(|(p, _)| p.as_str().to_owned()));
    assert_eq!(property.as_deref(), Some(T));
}

/// The context an HTTP `Link` header names resolves against the URL it was
/// read from too.
#[tokio::test]
async fn a_link_header_context_resolves_against_its_final_url() {
    let input = RemoteDocument::new_full(
        Some(iri("http://example.com/input.json")),
        None,
        Some(iri(MOVED)),
        HashSet::default(),
        json(r#"{"@id": "http://example.com/n", "t": "a", "u": "b"}"#),
    );
    assert_eq!(expanded_properties(&input, Options::default()).await, [T, U]);
}

/// An `expandContext` named by URL resolves against that context's URL, not the
/// input's.
#[tokio::test]
async fn an_expand_context_read_from_a_url_resolves_against_it() {
    let input = document("http://example.com/input.jsonld", r#"{"@id": "http://example.com/n", "t": "a", "u": "b"}"#);
    let options = Options::default().with_expand_context(RemoteContextReference::Iri(iri(MOVED)));
    assert_eq!(expanded_properties(&input, options).await, [T, U]);
}

/// A compaction context named by URL resolves against the input, as the
/// `@context` the compacted document embeds will.
#[tokio::test]
async fn a_compaction_context_read_from_a_url_resolves_against_the_input() {
    let input = document(
        "http://example.org/dir/input.jsonld",
        &format!(r#"{{"@id": "http://example.com/n", "{T}": "a"}}"#),
    );
    let compacted = input
        .compact_with(no_vocabulary_mut(), RemoteContextReference::Iri(iri(RELATIVE)), &loader())
        .await
        .unwrap();
    let Value::Object(object) = compacted else {
        panic!("expected an object, got {compacted:?}");
    };
    assert!(object.get("t").next().is_some(), "{object:?}");
}

/// A compaction context held in memory has no URL of its own, and resolves
/// against the input's.
#[tokio::test]
async fn a_compaction_context_held_in_memory_resolves_against_the_input() {
    let input = document(
        "http://example.org/dir/input.jsonld",
        &format!(r#"{{"@id": "http://example.com/n", "{T}": "a"}}"#),
    );
    let context = Context::try_from_json(&json(r#""terms.jsonld""#)).unwrap();
    let context = RemoteContextReference::Loaded(RemoteDocument::new(None, None, context));
    let compacted = input.compact_with(no_vocabulary_mut(), context, &loader()).await.unwrap();
    let Value::Object(object) = compacted else {
        panic!("expected an object, got {compacted:?}");
    };
    assert!(object.get("t").next().is_some(), "{object:?}");
}

/// The reference behaviour: the context processing algorithm dereferences
/// the remote context itself.
#[tokio::test]
async fn a_document_context_read_from_a_url_ignores_its_base() {
    let input = document(INPUT, &format!(r#"{{"@context": "{BASED}", "@id": "node", "t": "a"}}"#));
    assert_eq!(expanded_id(&input, Options::default()).await, "http://example.com/dir/node");
}

#[tokio::test]
async fn a_link_header_context_ignores_its_base() {
    let input = RemoteDocument::new_full(
        Some(iri(INPUT)),
        None,
        Some(iri(BASED)),
        HashSet::default(),
        json(r#"{"@id": "node", "t": "a"}"#),
    );
    assert_eq!(expanded_id(&input, Options::default()).await, "http://example.com/dir/node");
}

#[tokio::test]
async fn an_expand_context_read_from_a_url_ignores_its_base() {
    let input = document(INPUT, r#"{"@id": "node", "t": "a"}"#);
    let options = Options::default().with_expand_context(RemoteContextReference::Iri(iri(BASED)));
    assert_eq!(expanded_id(&input, options).await, "http://example.com/dir/node");
}

#[tokio::test]
async fn an_expand_context_held_in_memory_applies_its_base() {
    let input = document(INPUT, r#"{"@id": "node", "t": "a"}"#);
    let options = Options::default().with_expand_context(based_in_memory());
    assert_eq!(expanded_id(&input, options).await, "http://example.net/base/node");
}

/// An input read from no URL, so that only a context's `@base` gives
/// compaction a base IRI to make identifiers relative to.
fn unbased_input() -> RemoteDocument {
    RemoteDocument::new(
        None,
        None,
        json(r#"{"@id": "http://example.net/base/node", "http://example.org/terms#t": "a"}"#),
    )
}

#[tokio::test]
async fn a_compaction_context_read_from_a_url_applies_its_base() {
    let context = RemoteContextReference::Iri(iri(BASED));
    assert_eq!(compacted_id(&unbased_input(), context).await, "node");
}

#[tokio::test]
async fn a_compaction_context_held_in_memory_applies_its_base() {
    assert_eq!(compacted_id(&unbased_input(), based_in_memory()).await, "node");
}
