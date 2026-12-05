#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! Every key of an index map applies to the items under it, unless the key
//! expands to `@none`. Step 13.8.3.4 of the [expansion algorithm][1]
//! IRI-expands each key, which turns a key in keyword form (`"@foo"`) into
//! null, and steps 13.8.3.7.2 and 13.8.3.7.3 skip only an expanded index of
//! `@none`. Such a key is therefore added to its items: as their `@index`, or
//! under the index property of a property-based index map.
//!
//! Steps 13.8.3.7.4 and 13.8.3.7.5 give the items of such a key an `@id` of
//! null and a `@type` of null, which no node object can hold. The processor
//! holds a null `@id` as a node without an identifier, wherever one arises,
//! and adds no type.
//!
//! [1]: https://www.w3.org/TR/json-ld11-api/#expansion-algorithm
use jsonld::{
    ExpandedDocument,
    JsonLdProcessor,
    NoLoader,
    RemoteDocument,
    TryFromJson,
    rdfx::vocabulary::no_vocabulary_mut,
    syntax::{Parse, Value},
};

fn json(text: &str) -> Value {
    Value::parse_str(text).unwrap().0
}

/// Asserts that `input` expands to the expanded document written as
/// `expected`.
async fn assert_expands_to(input: &str, expected: &str) {
    let expanded = RemoteDocument::new(None, None, json(input)).expand(&NoLoader).await.unwrap();
    let expected = ExpandedDocument::try_from_json_in(no_vocabulary_mut(), json(expected)).unwrap();
    assert!(expanded == expected, "{input}\nexpanded to\n{expanded:?}\nexpected\n{expected:?}");
}

#[tokio::test]
async fn an_index_map_key_in_keyword_form_is_kept_as_the_index() {
    assert_expands_to(
        r#"{
            "@context": {"idx": {"@id": "http://example.org/idx", "@container": "@index"}},
            "idx": {
                "@foo": {"@id": "http://example.org/a"},
                "@none": {"@id": "http://example.org/b"},
                "foo": {"@id": "http://example.org/c"}
            }
        }"#,
        r#"[{"http://example.org/idx": [
            {"@id": "http://example.org/a", "@index": "@foo"},
            {"@id": "http://example.org/b"},
            {"@id": "http://example.org/c", "@index": "foo"}
        ]}]"#,
    )
    .await;
}

#[tokio::test]
async fn an_index_map_key_naming_a_term_defined_as_null_is_kept_as_the_index() {
    assert_expands_to(
        r#"{
            "@context": {"nil": null, "idx": {"@id": "http://example.org/idx", "@container": "@index"}},
            "idx": {"nil": {"@id": "http://example.org/a"}}
        }"#,
        r#"[{"http://example.org/idx": [{"@id": "http://example.org/a", "@index": "nil"}]}]"#,
    )
    .await;
}

#[tokio::test]
async fn an_index_map_key_aliasing_none_leaves_the_item_unindexed() {
    assert_expands_to(
        r#"{
            "@context": {"none": "@none", "idx": {"@id": "http://example.org/idx", "@container": "@index"}},
            "idx": {"none": {"@id": "http://example.org/a"}}
        }"#,
        r#"[{"http://example.org/idx": [{"@id": "http://example.org/a"}]}]"#,
    )
    .await;
}

#[tokio::test]
async fn a_property_index_map_key_in_keyword_form_is_kept_as_the_index_value() {
    assert_expands_to(
        r#"{
            "@context": {
                "idx": {"@id": "http://example.org/idx", "@container": "@index", "@index": "http://example.org/k"}
            },
            "idx": {
                "@foo": {"@id": "http://example.org/a"},
                "@none": {"@id": "http://example.org/b"},
                "foo": {"@id": "http://example.org/c"}
            }
        }"#,
        r#"[{"http://example.org/idx": [
            {"@id": "http://example.org/a", "http://example.org/k": [{"@value": "@foo"}]},
            {"@id": "http://example.org/b"},
            {"@id": "http://example.org/c", "http://example.org/k": [{"@value": "foo"}]}
        ]}]"#,
    )
    .await;
}

/// Value Expansion IRI-expands the key for an index property whose type
/// mapping is `@id`: a key in keyword form gives `{"@id": null}`, held as a
/// node without an identifier.
#[tokio::test]
async fn a_property_index_map_key_in_keyword_form_is_a_node_without_an_identifier_under_an_id_typed_index() {
    assert_expands_to(
        r#"{
            "@context": {
                "@base": "http://example.org/",
                "k": {"@id": "http://example.org/k", "@type": "@id"},
                "idx": {"@id": "http://example.org/idx", "@container": "@index", "@index": "k"}
            },
            "idx": {
                "@foo": {"@id": "http://example.org/a"},
                "c": {"@id": "http://example.org/b"}
            }
        }"#,
        r#"[{"http://example.org/idx": [
            {"@id": "http://example.org/a", "http://example.org/k": [{}]},
            {"@id": "http://example.org/b", "http://example.org/k": [{"@id": "http://example.org/c"}]}
        ]}]"#,
    )
    .await;
}

#[tokio::test]
async fn an_id_map_key_in_keyword_form_leaves_the_node_without_an_identifier() {
    assert_expands_to(
        r#"{
            "@context": {
                "@base": "http://example.org/",
                "p": "http://example.org/p",
                "idm": {"@id": "http://example.org/idm", "@container": "@id"}
            },
            "idm": {
                "@foo": {"p": "x"},
                "a": {"p": "y"}
            }
        }"#,
        r#"[{"http://example.org/idm": [
            {"http://example.org/p": [{"@value": "x"}]},
            {"@id": "http://example.org/a", "http://example.org/p": [{"@value": "y"}]}
        ]}]"#,
    )
    .await;
}

#[tokio::test]
async fn a_type_map_key_in_keyword_form_adds_no_type() {
    assert_expands_to(
        r#"{
            "@context": {
                "@vocab": "http://example.org/",
                "tm": {"@id": "http://example.org/tm", "@container": "@type"}
            },
            "tm": {
                "@foo": [
                    {"@id": "http://example.org/a"},
                    {"@id": "http://example.org/b", "@type": "U"}
                ],
                "T": {"@id": "http://example.org/c"}
            }
        }"#,
        r#"[{"http://example.org/tm": [
            {"@id": "http://example.org/a"},
            {"@id": "http://example.org/b", "@type": ["http://example.org/U"]},
            {"@id": "http://example.org/c", "@type": ["http://example.org/T"]}
        ]}]"#,
    )
    .await;
}
