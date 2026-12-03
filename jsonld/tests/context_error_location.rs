#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! An invalid `@context` is reported where it is invalid: a term definition the
//! [create term definition algorithm][1] refuses names its term, and a remote
//! document no context can be extracted from names its URL. Both the
//! synchronous fast path and the loader-driven path report the same error.
//!
//! [1]: https://www.w3.org/TR/json-ld11-api/#create-term-definition
use jsonld::{
    ContextLoadError,
    ExtractContextError,
    IriBuf,
    RemoteContextReference,
    RemoteDocument,
    context_processing::{Error, Process},
    rdfx::vocabulary::no_vocabulary_mut,
    syntax::{
        ErrorCode,
        Parse,
        TryFromJson,
        Value,
        context::{Context, InvalidContext, definition::KeyOrKeyword},
    },
};
use std::collections::HashMap;

/// A remote context that defines nothing, named first so processing leaves the
/// synchronous fast path.
const EMPTY_REMOTE: &str = "http://example.com/empty.jsonld";

/// A remote document whose `@context` defines a term as a number.
const INVALID_REMOTE: &str = "http://example.com/invalid.jsonld";

type MapLoader = HashMap<IriBuf, RemoteDocument>;

fn loader() -> MapLoader {
    [(EMPTY_REMOTE, r#"{"@context": {}}"#), (INVALID_REMOTE, r#"{"@context": {"speed": 5}}"#)]
        .into_iter()
        .map(|(url, body)| {
            let url = IriBuf::new(url.to_owned()).unwrap();
            let (json, _) = Value::parse_str(body).unwrap();
            (url.clone(), RemoteDocument::new(Some(url), None, json))
        })
        .collect()
}

/// The error processing the context written as `json` ends with.
fn processing_error(json: &str) -> Error<<MapLoader as jsonld::Loader>::Error> {
    let (value, _) = Value::parse_str(json).unwrap();
    let context = Context::try_from_json(&value).unwrap();
    let loader = loader();
    let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
    runtime
        .block_on(async { context.process(no_vocabulary_mut(), &loader, None).await.map(|_| ()) })
        .expect_err("the context does not process")
}

/// The term an error is located in, and the code of its cause.
fn located<E>(error: &Error<E>) -> (&KeyOrKeyword, ErrorCode) {
    let Error::TermDefinition { term, error: cause } = error else {
        panic!("expected a located term definition error, got {}", error.code());
    };
    assert!(!matches!(**cause, Error::TermDefinition { .. }), "a located error is never located twice");
    (term, cause.code())
}

#[test]
fn a_cyclic_iri_mapping_names_the_term_reached_again() {
    let error = processing_error(r#"{"a": "b:x", "b": "a:y"}"#);
    let (term, cause) = located(&error);
    assert_eq!(term.as_str(), "a");
    assert_eq!(cause, ErrorCode::CyclicIriMapping);
    assert_eq!(error.code(), ErrorCode::CyclicIriMapping);
}

#[test]
fn the_loader_driven_path_locates_a_cyclic_iri_mapping_as_the_fast_path_does() {
    let fast = processing_error(r#"{"a": "b:x", "b": "a:y"}"#);
    let loaded = processing_error(&format!(r#"["{EMPTY_REMOTE}", {{"a": "b:x", "b": "a:y"}}]"#));
    assert_eq!(located(&loaded).0, located(&fast).0);
    assert_eq!(located(&loaded).1, located(&fast).1);
}

#[test]
fn a_term_depending_on_an_invalid_term_names_the_invalid_one() {
    let error = processing_error(r#"{"speed": "ex:speed", "ex": {"@id": "http://example.com/", "@reverse": "http://example.com/r"}}"#);
    let (term, cause) = located(&error);
    assert_eq!(term.as_str(), "ex");
    assert_eq!(cause, ErrorCode::InvalidReverseProperty);
}

#[test]
fn a_remote_context_that_cannot_be_extracted_names_its_url() {
    let error = processing_error(&format!(r#""{INVALID_REMOTE}""#));
    let Error::ContextLoadingFailed(ContextLoadError::ContextExtractionFailed { target, error }) = error else {
        panic!("expected an extraction failure, got {error}");
    };
    assert_eq!(target.as_str(), INVALID_REMOTE);
    let ExtractContextError::Syntax(invalid) = error else {
        panic!("expected a syntax failure, got {error}");
    };
    assert!(matches!(&invalid, InvalidContext::Entry { key, .. } if key.as_str() == "speed"), "{invalid}");
}

#[test]
fn loading_a_context_reference_names_the_url_it_cannot_extract_from() {
    let reference = RemoteContextReference::Iri(IriBuf::new(INVALID_REMOTE.to_owned()).unwrap());
    let loader = loader();
    let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
    let error = runtime
        .block_on(reference.load_context_with(no_vocabulary_mut(), &loader))
        .expect_err("the document's context is invalid");
    let ContextLoadError::ContextExtractionFailed { target, .. } = error else {
        panic!("expected an extraction failure, got {error}");
    };
    assert_eq!(target.as_str(), INVALID_REMOTE);
}

/// Each layer of an error describes itself and hands its cause on as its
/// `source`, so a reporter walking the chain names each layer once: the
/// remote document, its `@context` entry, the term, and what is wrong with the
/// term's definition.
#[test]
fn each_layer_of_an_error_describes_itself_once() {
    let error = processing_error(&format!(r#""{INVALID_REMOTE}""#));

    let mut layers = vec![error.to_string()];
    let mut cause = std::error::Error::source(&error);
    while let Some(error) = cause {
        layers.push(error.to_string());
        cause = error.source();
    }

    assert_eq!(
        layers,
        [
            format!("context extraction from `{INVALID_REMOTE}` failed"),
            "invalid `@context` entry".to_owned(),
            "invalid entry `speed`".to_owned(),
            "unexpected number, expected string or object".to_owned(),
        ]
    );
}

/// A remote context nothing serves.
const MISSING_REMOTE: &str = "http://example.com/missing.jsonld";

/// The URL of the remote context `error` failed to load, through the
/// accessors a caller reads it with.
fn missing_context_of<E>(error: Option<&Error<E>>) -> String {
    let error = error.expect("the failure is a context processing failure");
    let Some(ContextLoadError::LoadingDocumentFailed(load)) = error.loading_error() else {
        panic!("expected a remote context that failed to load, got {}", error.code());
    };
    load.target.as_str().to_owned()
}

/// A scoped context that fails to load is an invalid scoped context
/// (Create Term Definition step 21.3), located in its term, and the remote
/// context that failed is found past both.
#[test]
fn a_scoped_context_that_fails_to_load_is_found_past_its_term() {
    let error = processing_error(&format!(r#"{{"t": {{"@id": "http://example.com/t", "@context": "{MISSING_REMOTE}"}}}}"#));
    let (term, cause) = located(&error);
    assert_eq!(term.as_str(), "t");
    assert_eq!(cause, ErrorCode::InvalidScopedContext);
    assert_eq!(missing_context_of(Some(&error)), MISSING_REMOTE);
}

/// Expansion and compaction both expose the context that failed to load,
/// whether the document names it or the operation is given it.
#[test]
fn the_processor_errors_expose_the_context_that_failed_to_load() {
    use jsonld::JsonLdProcessor;

    let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
    let loader = loader();
    let document = |body: String| {
        let (json, _) = Value::parse_str(&body).unwrap();
        RemoteDocument::new(Some(IriBuf::new("http://example.com/doc.jsonld".to_owned()).unwrap()), None, json)
    };

    let named = document(format!(r#"{{"@context": "{MISSING_REMOTE}", "@id": "http://example.com/n"}}"#));
    let expanded = runtime.block_on(named.expand(&loader)).expect_err("the named context does not load");
    assert_eq!(missing_context_of(expanded.context_processing_error()), MISSING_REMOTE);

    let plain = document(r#"{"@id": "http://example.com/n", "http://example.com/p": "v"}"#.to_owned());
    let given = RemoteContextReference::Iri(IriBuf::new(MISSING_REMOTE.to_owned()).unwrap());
    let compacted = runtime.block_on(plain.compact(given, &loader)).expect_err("the given context does not load");
    assert_eq!(missing_context_of(compacted.context_processing_error()), MISSING_REMOTE);
}
