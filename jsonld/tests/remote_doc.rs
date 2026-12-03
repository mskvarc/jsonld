#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! The W3C remote document suite: [Remote Document and Context
//! Retrieval][1], read over HTTP.
//!
//! Each test's input is served by an HTTP server of the test's own, which
//! applies the test's options to the input alone, as the suite describes them:
//! `contentType` is its media type, `httpLink` its `Link` headers, and
//! `redirectTo` with `httpStatus` a redirect. Every other document is served as
//! itself, with the media type of its file extension. The documents are read
//! by [`ReqwestLoader`], so the suite exercises the loader's own handling of
//! redirects, media types and `Link` headers, and the processor's use of what
//! the loader reports: a document's final URL and its context link.
//!
//! The server stands in for `https://w3c.github.io`, under the same paths, so
//! the URLs the expected outputs name are read with the server's origin in
//! place of that one.
//!
//! [1]: https://www.w3.org/TR/json-ld11-api/#remote-document-and-context-retrieval
use contextual::WithContext;
use iri_rs::{Iri, IriBuf};
use jsonld::{
    ExpandError,
    ExpandedDocument,
    JsonLdProcessor,
    LoadError,
    Options,
    Print,
    RemoteDocumentReference,
    ReqwestLoader,
    TryFromJson,
    loader::reqwest::Error as HttpError,
    syntax::{ErrorCode, Parse, Value},
};
use rdfx::vocabulary::{IndexVocabulary, IriVocabularyMut};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    net::{TcpListener, TcpStream},
    path::PathBuf,
    thread,
};
use tokio::runtime::Builder as RuntimeBuilder;

#[jsonld_testing::test_suite("https://w3c.github.io/json-ld-api/tests/remote-doc-manifest.jsonld")]
#[mount("https://w3c.github.io/json-ld-api", "tests/json-ld-api")]
#[iri_prefix("rdf" = "http://www.w3.org/1999/02/22-rdf-syntax-ns#")]
#[iri_prefix("rdfs" = "http://www.w3.org/2000/01/rdf-schema#")]
#[iri_prefix("manifest" = "http://www.w3.org/2001/sw/DataAccess/tests/test-manifest#")]
#[iri_prefix("test" = "https://w3c.github.io/json-ld-api/tests/vocab#")]
// The context the `Link` header names is an HTML document, whose `@context`
// only HTML script extraction reads, and this implementation reads no HTML.
#[ignore_test("#t0013", see = "https://www.w3.org/TR/json-ld11/#embedding-json-ld-in-html-documents")]
mod remote_doc {
    use iri_rs::Iri;

    #[iri("test:ExpandTest")]
    pub struct Test {
        #[iri("rdfs:comment")]
        pub comments: &'static [&'static str],

        #[iri("manifest:action")]
        pub input: Iri<&'static str>,

        #[iri("manifest:name")]
        pub name: &'static str,

        #[iri("test:option")]
        pub options: Options,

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
        #[iri("test:contentType")]
        pub content_type: Option<&'static str>,

        #[iri("test:httpLink")]
        pub http_link: &'static [&'static str],

        #[iri("test:redirectTo")]
        pub redirect_to: Option<Iri<&'static str>>,

        #[iri("test:httpStatus")]
        pub http_status: Option<&'static str>,
    }
}

/// The origin the suite's documents are published under, which the server
/// stands in for.
const PUBLISHED: &str = "https://w3c.github.io/";

impl remote_doc::Test {
    fn run(self) {
        let child = thread::Builder::new()
            .spawn(|| RuntimeBuilder::new_current_thread().enable_all().build().unwrap().block_on(self.async_run()))
            .unwrap();

        child.join().unwrap();
    }

    async fn async_run(self) {
        let comments = format!("{}\n{}", self.name, self.comments.join("\n"));
        let origin = Server::for_test(&self).start();
        let served = |published: Iri<&str>| IriBuf::new(published.as_str().replacen(PUBLISHED, &origin, 1)).unwrap();

        let mut vocabulary: IndexVocabulary = IndexVocabulary::new();
        let input = RemoteDocumentReference::iri(vocabulary.insert(served(self.input).as_ref()));
        let result = input.expand_with_using(&mut vocabulary, &ReqwestLoader::new(), Options::default()).await;

        match self.desc {
            remote_doc::Description::Positive { expect } => {
                let expanded = result.unwrap_or_else(|error| panic!("expansion failed: {error}\n{comments}"));
                let text = fs::read_to_string(file_of(expect.as_str())).unwrap().replace(PUBLISHED, &origin);
                let (json, _) = Value::parse_str(&text).unwrap();
                let expected = ExpandedDocument::try_from_json_in(&mut vocabulary, json).unwrap();

                assert!(
                    expanded == expected,
                    "test failed\n{comments}\noutput=\n{}\nexpected=\n{}",
                    expanded.with(&vocabulary).pretty_print(),
                    expected.with(&vocabulary).pretty_print()
                );
            }
            remote_doc::Description::Negative { expected_error_code } => match result {
                Ok(expanded) => panic!(
                    "expansion succeeded when it should have failed with `{expected_error_code}`\n{comments}\noutput=\n{}",
                    expanded.with(&vocabulary).pretty_print()
                ),
                Err(error) => assert_eq!(manifest_code(&error).as_str(), expected_error_code, "{error}\n{comments}"),
            },
        }
    }
}

/// The code the manifest names for `error`.
///
/// [`ExpandError::code`] reports every loader failure as `loading document
/// failed`, so the one failure the HTTP loader tells apart is read from the
/// loader's own error.
fn manifest_code(error: &ExpandError<HttpError>) -> ErrorCode {
    match error {
        ExpandError::Loading(LoadError {
            source: HttpError::MultipleContextLinkHeaders,
            ..
        }) => ErrorCode::MultipleContextLinkHeaders,
        other => other.code(),
    }
}

/// The file of the mounted suite a published URL names.
fn file_of(published: &str) -> PathBuf {
    let path = published.strip_prefix(PUBLISHED).expect("the suite publishes its documents there");
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests").join(path)
}

/// One test's HTTP server.
struct Server {
    /// The request path of the test's input.
    input: String,
    /// The input's media type, when the test names one.
    content_type: Option<&'static str>,
    /// The input's `Link` header values.
    links: &'static [&'static str],
    /// The redirect the input answers with: its status and the published URL
    /// it points to.
    redirect: Option<(&'static str, Iri<&'static str>)>,
}

impl Server {
    fn for_test(test: &remote_doc::Test) -> Self {
        Self {
            input: path_of(test.input.as_str()).to_owned(),
            content_type: test.options.content_type,
            links: test.options.http_link,
            redirect: test.options.redirect_to.map(|target| (test.options.http_status.unwrap_or("301"), target)),
        }
    }

    /// Serve every connection on a thread of its own, and return the origin,
    /// with its trailing slash, that stands in for [`PUBLISHED`].
    fn start(self) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}/", listener.local_addr().unwrap());
        let served_origin = origin.clone();
        thread::spawn(move || {
            for stream in listener.incoming() {
                self.respond(stream.unwrap(), &served_origin);
            }
        });
        origin
    }

    fn respond(&self, mut stream: TcpStream, origin: &str) {
        let mut reader = BufReader::new(&stream);
        let mut request_line = String::new();
        reader.read_line(&mut request_line).unwrap();
        let mut header = String::new();
        while reader.read_line(&mut header).unwrap() > 2 {
            header.clear();
        }
        let path = request_line.split(' ').nth(1).unwrap_or_default().to_owned();

        let response = if path == self.input {
            match self.redirect {
                Some((status, target)) => Response::redirect(status, &target.as_str().replacen(PUBLISHED, origin, 1)),
                None => Response::file(&path, self.content_type, self.links),
            }
        } else {
            Response::file(&path, None, &[])
        };
        stream.write_all(&response.0).unwrap();
    }
}

/// The request path a published URL is served under.
fn path_of(published: &str) -> &str {
    &published[PUBLISHED.len() - 1..]
}

/// A whole HTTP/1.1 response, closing its connection.
struct Response(Vec<u8>);

impl Response {
    fn redirect(status: &str, location: &str) -> Self {
        Self::new(status, &[("Location", location)], &[])
    }

    /// The suite's file at `path`, with `content_type` or the media type of its
    /// extension, and `links` as its `Link` headers.
    fn file(path: &str, content_type: Option<&str>, links: &[&str]) -> Self {
        let Ok(body) = fs::read(file_of(&format!("{PUBLISHED}{}", &path[1..]))) else {
            return Self::new("404", &[], &[]);
        };
        let content_type = content_type.unwrap_or_else(|| media_type_of(path));
        let mut headers = vec![("Content-Type", content_type)];
        headers.extend(links.iter().map(|link| ("Link", *link)));
        Self::new("200", &headers, &body)
    }

    fn new(status: &str, headers: &[(&str, &str)], body: &[u8]) -> Self {
        let mut head = format!("HTTP/1.1 {status} Status\r\nContent-Length: {}\r\nConnection: close\r\n", body.len());
        for (name, value) in headers {
            head.push_str(&format!("{name}: {value}\r\n"));
        }
        head.push_str("\r\n");
        let mut bytes = head.into_bytes();
        bytes.extend_from_slice(body);
        Self(bytes)
    }
}

/// The media type a file of the suite is served with, by its extension.
fn media_type_of(path: &str) -> &'static str {
    match path.rsplit_once('.').map(|(_, extension)| extension) {
        Some("jsonld") => "application/ld+json",
        Some("json") => "application/json",
        Some("html") => "text/html",
        _ => "application/octet-stream",
    }
}
