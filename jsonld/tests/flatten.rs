#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unreachable)]
use contextual::WithContext;
use iri_rs::iri;
use jsonld::{Dereference, JsonLdProcessor, Print, RemoteDocument, RemoteDocumentReference};
use rdfx::vocabulary::{IndexVocabulary, IriIndex, IriVocabularyMut};
use tokio::runtime::Builder as RuntimeBuilder;

#[jsonld_testing::test_suite("https://w3c.github.io/json-ld-api/tests/flatten-manifest.jsonld")]
#[mount("https://w3c.github.io/json-ld-api", "tests/json-ld-api")]
#[iri_prefix("rdf" = "http://www.w3.org/1999/02/22-rdf-syntax-ns#")]
#[iri_prefix("rdfs" = "http://www.w3.org/2000/01/rdf-schema#")]
#[iri_prefix("manifest" = "http://www.w3.org/2001/sw/DataAccess/tests/test-manifest#")]
#[iri_prefix("test" = "https://w3c.github.io/json-ld-api/tests/vocab#")]
mod flatten {
    use iri_rs::Iri;

    #[iri("test:FlattenTest")]
    pub struct Test {
        #[iri("rdfs:comment")]
        pub comments: &'static [&'static str],

        #[iri("manifest:action")]
        pub input: Iri<&'static str>,

        #[iri("manifest:name")]
        pub name: &'static str,

        #[iri("test:option")]
        pub options: Options,

        #[iri("test:context")]
        pub context: Option<Iri<&'static str>>,

        #[iri("rdf:type")]
        pub desc: Description,
    }

    pub enum Description {
        #[iri("test:PositiveEvaluationTest")]
        Positive {
            #[iri("manifest:result")]
            expect: Iri<&'static str>,
        },
        #[iri("test:NegativeEvaluationTest")]
        Negative {
            #[iri("manifest:result")]
            expected_error_code: &'static str,
        },
    }

    #[derive(Default)]
    pub struct Options {
        #[iri("test:base")]
        pub base: Option<Iri<&'static str>>,

        #[iri("test:expandContext")]
        pub expand_context: Option<Iri<&'static str>>,

        #[iri("test:processingMode")]
        pub processing_mode: Option<jsonld::ProcessingMode>,

        #[iri("test:specVersion")]
        pub spec_version: Option<&'static str>,

        #[iri("test:normative")]
        pub normative: Option<bool>,

        #[iri("test:compactToRelative")]
        pub compact_to_relative: Option<bool>,

        #[iri("test:compactArrays")]
        pub compact_arrays: Option<bool>,
    }
}

impl flatten::Test {
    fn run(self) {
        let child = std::thread::Builder::new()
            .spawn(|| RuntimeBuilder::new_current_thread().build().unwrap().block_on(self.async_run()))
            .unwrap();

        child.join().unwrap();
    }

    async fn async_run(self) {
        if !self.options.normative.unwrap_or(true) {
            tracing::warn!("ignoring test `{}` (non normative)", self.name);
            return;
        }

        let comments = self.comments.join("\n");

        let mut vocabulary: IndexVocabulary = IndexVocabulary::new();
        let mut loader = jsonld::FsLoader::default();
        loader.mount(iri!("https://w3c.github.io/json-ld-api").into(), "tests/json-ld-api");

        let mut options: jsonld::Options<IriIndex> = jsonld::Options::default();
        if self.options.spec_version == Some("json-ld-1.0") {
            options.processing_mode = jsonld::ProcessingMode::JsonLd1_0;
        }
        if let Some(p) = self.options.processing_mode {
            options.processing_mode = p;
        }

        options.base = self.options.base.map(|iri| vocabulary.insert(iri));
        options.expand_context = self.options.expand_context.map(|iri| RemoteDocumentReference::Iri(vocabulary.insert(iri)));

        options.compact_arrays = self.options.compact_arrays.unwrap_or(true);
        options.compact_to_relative = self.options.compact_to_relative.unwrap_or(true);

        let input = vocabulary.insert(self.input);
        let context = self.context.map(|iri| RemoteDocumentReference::Iri(vocabulary.insert(iri)));

        match self.desc {
            flatten::Description::Positive { expect } => {
                let json_ld = loader.dereference(&mut vocabulary, input).await.unwrap();

                let mut generator = rdfx::generator::Blank::new_with_prefix("b".to_string()).unwrap();
                let flattened = json_ld
                    .flatten_full(&mut vocabulary, &mut generator, context.clone(), &loader, options.clone(), ())
                    .await
                    .unwrap();
                let flattened = RemoteDocument::new(Some(input), None, flattened);

                let expect = vocabulary.insert(expect);
                let mut expect = loader.dereference(&mut vocabulary, expect).await.unwrap();
                expect.set_url(Some(input));

                let expand_options: jsonld::Options<IriIndex> = jsonld::Options::default();
                let success = flattened.compare_full(&expect, &mut vocabulary, &loader, expand_options, ()).await.unwrap();

                assert!(
                    success,
                    "test failed\n{comments}\noutput=\n{}\nexpected=\n{}",
                    flattened.with(&vocabulary).document().pretty_print(),
                    expect.document().with(&vocabulary).pretty_print()
                );
            }
            flatten::Description::Negative { expected_error_code } => {
                // The input is passed by URL, so that a test whose input fails
                // to load checks the code the processor reports for it too.
                let mut generator = rdfx::generator::Blank::new_with_prefix("b".to_string()).unwrap();
                let result = RemoteDocumentReference::iri(input)
                    .flatten_full(&mut vocabulary, &mut generator, context, &loader, options, ())
                    .await;

                match result {
                    Ok(flattened) => panic!(
                        "flattening succeeded when it should have failed with `{expected_error_code}`\n{comments}\noutput=\n{}",
                        flattened.with(&vocabulary).pretty_print()
                    ),
                    Err(error) => assert_eq!(
                        error.code().as_str(),
                        expected_error_code,
                        "flattening failed with another code than the expected one\n{comments}\nerror: {}",
                        error_chain(&error)
                    ),
                }
            }
        }
    }
}

/// `error` followed by each error of its `source()` chain, so a failed
/// assertion shows every layer of the error that was raised.
fn error_chain(error: &dyn std::error::Error) -> String {
    let mut text = error.to_string();
    let mut cause = error.source();
    while let Some(error) = cause {
        text.push_str(": ");
        text.push_str(&error.to_string());
        cause = error.source();
    }
    text
}
