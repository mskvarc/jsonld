//! Implementation of the [JSON-LD context processing algorithm][1].
//!
//! Context processing turns a `@context` as it appears in a document — a
//! syntactic [`jsonld_syntax::context::Context`] — into an *active context*: a
//! [`Context`] holding the term definitions, base IRI, vocabulary mapping,
//! default language and default base direction that expansion and compaction
//! consult. Remote contexts referenced by IRI are fetched through a
//! [`Loader`], and `@import` is resolved by merging the imported definition
//! underneath the importing one.
//!
//! The entry point is the [`Process`] trait, implemented for
//! [`jsonld_syntax::context::Context`]. [`Process::process`] uses a fresh
//! active context and the default [`Options`];
//! [`Process::process_full`] takes every parameter, including the warning
//! handler. Documents that reuse the same `@context` across many nodes should
//! go through [`Process::process_with_cache`] with a [`ProcessingCache`], which
//! collapses repeated processing of an identical context to a single run.
//!
//! [1]: https://www.w3.org/TR/json-ld11-api/#context-processing-algorithm
use algorithm::{Action, RejectVocab};
pub use jsonld_core::{Context, ProcessingMode, warning};
use jsonld_core::{ContextLoadError, LoadError, Loader};
use jsonld_syntax::{
    ErrorCode,
    context::definition::{KeyOrKeyword, KeyOrKeywordRef},
};
use rdfx::vocabulary::VocabularyMut;
use std::{fmt, hash::Hash};

/// The context processing algorithm itself, and the pieces it is built from.
pub mod algorithm;
mod cache;
mod processed;
mod stack;

pub use cache::ProcessingCache;
pub use processed::*;
pub use stack::MAX_REMOTE_CONTEXTS;
pub(crate) use stack::ProcessingStack;

/// Warnings that can be raised during context processing.
///
/// None of these abort processing; the specification asks a processor to report
/// them and carry on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Warning {
    /// A term is not a keyword but has the shape of one (it starts with `@`
    /// and is otherwise alphabetic).
    ///
    /// Raised when a context defines such a term, which is skipped. A term of
    /// that shape being expanded also expands to null, but this crate drops it
    /// silently there and does not raise this warning.
    KeywordLikeTerm(String),
    /// The `@id` or `@reverse` value of a term definition is not a keyword but
    /// has the shape of one, so the whole term definition is skipped.
    KeywordLikeValue(String),
    /// A value being expanded resolved to neither a well-formed IRI nor a blank
    /// node identifier, and is retained verbatim as an invalid identifier.
    MalformedIri(String),
}

impl fmt::Display for Warning {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::KeywordLikeTerm(s) => write!(f, "keyword-like term `{s}`"),
            Self::KeywordLikeValue(s) => write!(f, "keyword-like value `{s}`"),
            Self::MalformedIri(s) => write!(f, "malformed IRI `{s}`"),
        }
    }
}

impl<N> contextual::DisplayWithContext<N> for Warning {
    fn fmt_with(&self, _: &N, f: &mut fmt::Formatter) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

/// Handlers that can receive the [`Warning`]s raised during context processing.
///
/// A blanket alias for [`jsonld_core::warning::Handler<N, Warning>`][h], so any
/// handler of `Warning` qualifies — including [`warning::Tracing`] to report
/// them as `tracing` events, `()` to discard them, and [`warning::WarningBuf`]
/// to collect them for inspection.
///
/// [h]: jsonld_core::warning::Handler
/// [`warning::Tracing`]: jsonld_core::warning::Tracing
/// [`warning::WarningBuf`]: jsonld_core::warning::WarningBuf
pub trait WarningHandler<N>: jsonld_core::warning::Handler<N, Warning> {}

impl<N, H> WarningHandler<N> for H where H: jsonld_core::warning::Handler<N, Warning> {}

/// Errors that can happen during context processing.
///
/// An error raised while the [create term definition algorithm][1] defines a
/// term is located in that term by [`Self::TermDefinition`], so the error names
/// the term or keyword whose definition failed.
///
/// [1]: https://www.w3.org/TR/json-ld11-api/#create-term-definition
// `Display` and `Error` are written out rather than derived: the source of a
// `TermDefinition` is an `Error<E>` itself, and the bound `thiserror` infers
// for that recursive source cannot be proven, which would leave the type
// without an `Error` implementation.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error<E = std::convert::Infallible> {
    /// The definition of a term failed. Holds the term, or the keyword a
    /// context tried to define, and the error its definition raised.
    ///
    /// Defining a term may define the terms it depends on first; the error
    /// names the innermost term whose definition failed.
    TermDefinition {
        /// The term or keyword whose definition failed.
        term: KeyOrKeyword,
        /// Why the definition failed; never itself a [`Self::TermDefinition`].
        error: Box<Error<E>>,
    },

    /// A `null` context tried to clear an active context that holds protected
    /// term definitions, outside of a scope allowed to override them.
    InvalidContextNullification,

    /// A remote `@context` IRI could not be resolved against the base URL.
    ///
    /// Also used as a guard by the synchronous fast path, which refuses to
    /// continue if it meets a remote `@context` or an `@import` that the
    /// loader would have to fetch.
    LoadingDocumentFailed,

    /// A context declares `@version` while the processor is running in JSON-LD
    /// 1.0 mode.
    ProcessingModeConflict,

    /// A context entry is not permitted in the current processing mode.
    ///
    /// Raised for `@propagate`, `@import` and `@direction`, all of which are
    /// JSON-LD 1.1 additions, and for an `@import`ed context that itself
    /// contains `@import`.
    InvalidContextEntry,

    /// An `@import` value could not be resolved into an IRI against the base
    /// URL.
    InvalidImportValue,

    /// An `@import`ed document's `@context` is not a single context definition
    /// object.
    InvalidRemoteContext,

    /// A `@base` value is neither an absolute IRI nor resolvable against the
    /// context's current base IRI.
    InvalidBaseIri,

    /// A `@vocab` value did not expand to an IRI or blank node identifier.
    ///
    /// Also raised in JSON-LD 1.0 mode for a document-relative `@vocab`, which
    /// only became legal in 1.1.
    InvalidVocabMapping,

    /// A term definition depends on itself, directly or through a chain of
    /// prefixes or `@id` values.
    CyclicIriMapping,

    /// A term definition is malformed or uses a JSON-LD 1.1 entry in 1.0 mode.
    ///
    /// Raised for an empty term; for `@protected`, `@context`, `@nest` or
    /// `@prefix` under JSON-LD 1.0; for `@index` under JSON-LD 1.0 or without an
    /// `@index` container; for `@prefix` on a term containing `:` or `/`; for
    /// `@prefix` on a keyword alias; and for a stray `@propagate` inside a term
    /// definition.
    InvalidTermDefinition,

    /// A context tried to define a keyword as a term.
    ///
    /// `@type` is the one exception, and only under JSON-LD 1.1, where it may be
    /// given `@container: @set` and `@protected`.
    KeywordRedefinition,

    /// An `@protected` entry holds something other than a boolean.
    ///
    /// Rejected while parsing the context syntax, so context processing itself
    /// never raises this variant.
    InvalidProtectedValue,

    /// A `@type` entry in a term definition does not name a usable type.
    ///
    /// Raised when it expands to something that is not an IRI, `@id`, `@vocab`,
    /// `@json` or `@none`; when it is `@json` or `@none` under JSON-LD 1.0; and
    /// when a term with an `@type` container maps to a type other than `@id` or
    /// `@vocab`.
    InvalidTypeMapping,

    /// An `@reverse` term definition is malformed.
    ///
    /// Raised when it also carries `@id` or `@nest`, or when its `@container` is
    /// anything other than `@set`, `@index` or null.
    InvalidReverseProperty,

    /// A term could not be given an IRI mapping.
    ///
    /// Raised when an `@id` or `@reverse` value does not expand to an IRI or
    /// blank node identifier, when a term that looks like a compact IRI or a
    /// path does not expand back to its own `@id` (JSON-LD 1.1 only), and when a
    /// term has no `@id` and cannot be resolved through a prefix or the
    /// vocabulary mapping.
    InvalidIriMapping,

    /// A term definition tried to alias `@context`, which must never be
    /// aliasable.
    InvalidKeywordAlias,

    /// A `@container` value is not one of the permitted keywords or
    /// combinations, or uses `@graph`, `@id`, `@type`, an array or null under
    /// JSON-LD 1.0.
    InvalidContainerMapping,

    /// A `@context` inside a term definition failed to process.
    ///
    /// The specification reports every such failure under this one code
    /// (Create Term Definition step 21.3); the failure itself is kept as the
    /// source, so the chain still says why. The one exception is
    /// [`Self::ContextOverflow`], which is passed through unchanged: a
    /// resource limit says nothing about the scoped context's validity.
    InvalidScopedContext(Box<Error<E>>),

    /// A term marked `@protected` was redefined with a different meaning,
    /// outside of a scope allowed to override protected terms.
    ProtectedTermRedefinition,

    /// A document referenced by a remote `@context` or by `@import` yields no
    /// context.
    ///
    /// Either the [`Loader`] failed to fetch it, or it could not be reduced to
    /// a `@context`: it is not JSON-LD, has no top-level object with a
    /// `@context` entry, or holds a `@context` that is no valid context.
    ContextLoadingFailed(ContextLoadError<E>),

    /// A remote context includes itself, directly or indirectly.
    ///
    /// JSON-LD 1.0 only. Under 1.1 a context already on the remote-context
    /// stack is skipped while a scoped context is being validated and
    /// processed again everywhere else (context processing step 5.2.2), so only
    /// the [`Self::ContextOverflow`] limit constrains the chain.
    RecursiveContextInclusion,

    /// A processor-defined resource limit on context nesting was exceeded.
    ///
    /// Raised when the chain of remote contexts grows past
    /// [`MAX_REMOTE_CONTEXTS`], which is the limit the [context processing
    /// algorithm][1] mandates against unbounded remote context chains, and also
    /// when the synchronous fast path reaches its recursion depth limit on a
    /// deeply nested inline `@context`.
    ///
    /// [1]: <https://www.w3.org/TR/json-ld11-api/#context-processing-algorithm>
    ContextOverflow,

    /// A term had to be expanded through the vocabulary mapping while
    /// [`Options::vocab`] was set to [`Action::Reject`].
    ForbiddenVocab,
}

impl<E> fmt::Display for Error<E> {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::TermDefinition { term, .. } => write!(f, "invalid definition of `{term}`"),
            Self::InvalidContextNullification => f.write_str("invalid context nullification"),
            Self::LoadingDocumentFailed => f.write_str("remote document loading failed"),
            Self::ProcessingModeConflict => f.write_str("processing mode conflict"),
            Self::InvalidContextEntry => f.write_str("invalid `@context` entry"),
            Self::InvalidImportValue => f.write_str("invalid `@import` value"),
            Self::InvalidRemoteContext => f.write_str("invalid remote context"),
            Self::InvalidBaseIri => f.write_str("invalid base IRI"),
            Self::InvalidVocabMapping => f.write_str("invalid vocabulary mapping"),
            Self::CyclicIriMapping => f.write_str("cyclic IRI mapping"),
            Self::InvalidTermDefinition => f.write_str("invalid term definition"),
            Self::KeywordRedefinition => f.write_str("keyword redefinition"),
            Self::InvalidProtectedValue => f.write_str("invalid `@protected` value"),
            Self::InvalidTypeMapping => f.write_str("invalid type mapping"),
            Self::InvalidReverseProperty => f.write_str("invalid reverse property"),
            Self::InvalidIriMapping => f.write_str("invalid IRI mapping"),
            Self::InvalidKeywordAlias => f.write_str("invalid keyword alias"),
            Self::InvalidContainerMapping => f.write_str("invalid container mapping"),
            Self::InvalidScopedContext(_) => f.write_str("invalid scoped context"),
            Self::ProtectedTermRedefinition => f.write_str("protected term redefinition"),
            // Transparent: the loading error describes itself.
            Self::ContextLoadingFailed(error) => fmt::Display::fmt(error, f),
            Self::RecursiveContextInclusion => f.write_str("recursive context inclusion"),
            Self::ContextOverflow => f.write_str("context overflow"),
            Self::ForbiddenVocab => f.write_str("use of forbidden `@vocab`"),
        }
    }
}

impl<E> std::error::Error for Error<E>
where
    E: std::error::Error + 'static,
{
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::TermDefinition { error, .. } | Self::InvalidScopedContext(error) => Some(error.as_ref()),
            // Transparent, as its `Display` is: the source is the loading
            // error's own.
            Self::ContextLoadingFailed(error) => std::error::Error::source(error),
            _ => None,
        }
    }
}

impl<E> From<ContextLoadError<E>> for Error<E> {
    fn from(error: ContextLoadError<E>) -> Self {
        Self::ContextLoadingFailed(error)
    }
}

impl<E> From<LoadError<E>> for Error<E> {
    fn from(error: LoadError<E>) -> Self {
        Self::ContextLoadingFailed(ContextLoadError::LoadingDocumentFailed(error))
    }
}

impl<E> From<RejectVocab> for Error<E> {
    fn from(_value: RejectVocab) -> Self {
        Self::ForbiddenVocab
    }
}

impl<E> Error<E> {
    /// Returns the error that stopped the algorithm, past the
    /// [`Self::TermDefinition`] locating it, if any.
    #[must_use]
    pub fn cause(&self) -> &Self {
        match self {
            Self::TermDefinition { error, .. } => error,
            other => other,
        }
    }

    /// The remote context that failed to load, when that is what this error
    /// is: past the term definition locating it, and past a scoped context
    /// that failed because of it.
    #[must_use]
    pub fn loading_error(&self) -> Option<&ContextLoadError<E>> {
        match self.cause() {
            Self::ContextLoadingFailed(error) => Some(error),
            Self::InvalidScopedContext(error) => error.loading_error(),
            _ => None,
        }
    }

    /// Locates this error in the definition of `term`, unless it is already
    /// located in a term `term` depends on.
    pub(crate) fn in_definition_of(self, term: KeyOrKeywordRef) -> Self {
        match self {
            located @ Self::TermDefinition { .. } => located,
            error => Self::TermDefinition {
                term: term.to_owned(),
                error: Box::new(error),
            },
        }
    }

    /// Returns the JSON-LD error code this error is reported under: the code of
    /// its [`Self::cause`].
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::TermDefinition { .. } => self.cause().code(),
            Self::InvalidContextNullification => ErrorCode::InvalidContextNullification,
            Self::LoadingDocumentFailed => ErrorCode::LoadingDocumentFailed,
            Self::ProcessingModeConflict => ErrorCode::ProcessingModeConflict,
            Self::InvalidContextEntry => ErrorCode::InvalidContextEntry,
            Self::InvalidImportValue => ErrorCode::InvalidImportValue,
            Self::InvalidRemoteContext => ErrorCode::InvalidRemoteContext,
            Self::InvalidBaseIri => ErrorCode::InvalidBaseIri,
            Self::InvalidVocabMapping => ErrorCode::InvalidVocabMapping,
            Self::CyclicIriMapping => ErrorCode::CyclicIriMapping,
            Self::InvalidTermDefinition => ErrorCode::InvalidTermDefinition,
            Self::KeywordRedefinition => ErrorCode::KeywordRedefinition,
            Self::InvalidProtectedValue => ErrorCode::InvalidProtectedValue,
            Self::InvalidTypeMapping => ErrorCode::InvalidTypeMapping,
            Self::InvalidReverseProperty => ErrorCode::InvalidReverseProperty,
            Self::InvalidIriMapping => ErrorCode::InvalidIriMapping,
            Self::InvalidKeywordAlias => ErrorCode::InvalidKeywordAlias,
            Self::InvalidContainerMapping => ErrorCode::InvalidContainerMapping,
            Self::InvalidScopedContext(_) => ErrorCode::InvalidScopedContext,
            Self::ProtectedTermRedefinition => ErrorCode::ProtectedTermRedefinition,
            Self::ContextLoadingFailed(error) => error.code(),
            Self::RecursiveContextInclusion => ErrorCode::RecursiveContextInclusion,
            Self::ContextOverflow => ErrorCode::ContextOverflow,
            Self::ForbiddenVocab => ErrorCode::InvalidVocabMapping,
        }
    }
}

/// Result of context processing: the active context paired with the `@context` it
/// was built from, or the error that stopped the algorithm.
pub type ProcessingResult<'a, T, B, E> = Result<Processed<'a, T, B>, Error<E>>;

/// Contexts that can be processed into an active context.
pub trait Process {
    /// Processes this context on top of `active_context`, taking every parameter
    /// of the algorithm explicitly.
    ///
    /// `base_url` is the URL the context was written at; it is what relative
    /// `@context` IRIs, `@import` values and `@base` are resolved against.
    /// `loader` fetches remote contexts and `@import`ed documents. `warnings`
    /// receives the [`Warning`]s the algorithm reports without aborting.
    async fn process_full<N, L, W>(
        &self,
        vocabulary: &mut N,
        active_context: &Context<N::Iri, N::BlankId>,
        loader: &L,
        base_url: Option<N::Iri>,
        options: Options,
        warnings: W,
    ) -> Result<Processed<'_, N::Iri, N::BlankId>, Error<L::Error>>
    where
        N: VocabularyMut,
        N::Iri: Clone + Eq + Hash,
        N::BlankId: Clone + PartialEq,
        L: Loader,
        W: WarningHandler<N>;

    /// Processes this context as the `@context` of a remote document, read from
    /// `url` after any redirect, on top of `active_context`.
    ///
    /// This is how the algorithm processes a context it dereferences itself
    /// (step 5.2.6): against `url`, and as a remote context, so an `@base`
    /// entry in it is ignored (step 5.7). It is for a remote context loaded
    /// before processing starts, such as one an API call names by URL.
    async fn process_remote_full<N, L, W>(
        &self,
        vocabulary: &mut N,
        active_context: &Context<N::Iri, N::BlankId>,
        loader: &L,
        url: N::Iri,
        options: Options,
        warnings: W,
    ) -> Result<Processed<'_, N::Iri, N::BlankId>, Error<L::Error>>
    where
        N: VocabularyMut,
        N::Iri: Clone + Eq + Hash,
        N::BlankId: Clone + PartialEq,
        L: Loader,
        W: WarningHandler<N>;

    /// Processes this context as [`Process::process_full`] does, but consults
    /// `cache` first and stores the result on a miss.
    ///
    /// Worth using whenever the same `@context` is processed repeatedly against
    /// the same active context — the usual shape of a document with many nodes.
    /// See [`ProcessingCache`] for what makes a cached result reusable and for
    /// the lifetime the cache has to be given.
    async fn process_full_with_cache<N, L, W>(
        &self,
        vocabulary: &mut N,
        active_context: &Context<N::Iri, N::BlankId>,
        loader: &L,
        base_url: Option<N::Iri>,
        options: Options,
        warnings: W,
        cache: &ProcessingCache<N::Iri, N::BlankId>,
    ) -> Result<Processed<'_, N::Iri, N::BlankId>, Error<L::Error>>
    where
        N: VocabularyMut,
        N::Iri: Clone + Eq + Hash,
        N::BlankId: Clone + Eq + Hash,
        L: Loader,
        W: WarningHandler<N>;

    /// Processes this context as [`Process::process_full_with_cache`] does,
    /// reporting any warning as a `tracing` event.
    async fn process_with_cache<N, L>(
        &self,
        vocabulary: &mut N,
        active_context: &Context<N::Iri, N::BlankId>,
        loader: &L,
        base_url: Option<N::Iri>,
        options: Options,
        cache: &ProcessingCache<N::Iri, N::BlankId>,
    ) -> Result<Processed<'_, N::Iri, N::BlankId>, Error<L::Error>>
    where
        N: VocabularyMut,
        N::Iri: Clone + Eq + Hash,
        N::BlankId: Clone + Eq + Hash,
        L: Loader,
    {
        self.process_full_with_cache(vocabulary, active_context, loader, base_url, options, warning::Tracing, cache)
            .await
    }

    /// Processes this context as [`Process::process_full`] does, reporting any
    /// warning as a `tracing` event.
    async fn process_with<N, L>(
        &self,
        vocabulary: &mut N,
        active_context: &Context<N::Iri, N::BlankId>,
        loader: &L,
        base_url: Option<N::Iri>,
        options: Options,
    ) -> ProcessingResult<'_, N::Iri, N::BlankId, L::Error>
    where
        N: VocabularyMut,
        N::Iri: Clone + Eq + Hash,
        N::BlankId: Clone + PartialEq,
        L: Loader,
    {
        self.process_full(vocabulary, active_context, loader, base_url, options, warning::Tracing).await
    }

    /// Processes this context on top of a fresh, empty active context, with the
    /// default [`Options`], reporting any warning as a `tracing` event.
    ///
    /// This is the entry point for the `@context` of a document, as opposed to a
    /// scoped context layered on top of an existing one.
    async fn process<N, L>(&self, vocabulary: &mut N, loader: &L, base_url: Option<N::Iri>) -> Result<Processed<'_, N::Iri, N::BlankId>, Error<L::Error>>
    where
        N: VocabularyMut,
        N::Iri: Clone + Eq + Hash,
        N::BlankId: Clone + PartialEq,
        L: Loader,
    {
        let active_context = Context::default();
        self.process_full(vocabulary, &active_context, loader, base_url, Options::default(), warning::Tracing)
            .await
    }
}

/// Options of the context processing algorithm.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Options {
    /// Which version of JSON-LD to enforce.
    ///
    /// Under [`ProcessingMode::JsonLd1_0`] the 1.1 additions — `@import`,
    /// `@propagate`, `@direction`, `@protected`, `@nest`, `@prefix`, scoped
    /// contexts, document-relative `@vocab`, and the `@graph`/`@id`/`@type`
    /// containers — are rejected rather than honoured.
    pub processing_mode: ProcessingMode,

    /// Whether this context may redefine terms marked `@protected`.
    ///
    /// Set for a scoped context, which is allowed to replace the definitions of
    /// the context it is scoped within.
    pub override_protected: bool,

    /// Whether the processed context stays in effect for nested node objects.
    ///
    /// When `false`, the context in force before processing is retained as the
    /// result's *previous context* and restored on descending into a new node
    /// object. This is what limits a type-scoped context to the node it was
    /// introduced on.
    pub propagate: bool,

    /// What to do when a term has to be expanded through the vocabulary
    /// mapping.
    ///
    /// The default, [`Action::Keep`], is the specified behaviour.
    /// [`Action::Drop`] and [`Action::Reject`] let a caller refuse terms that
    /// only resolve because of `@vocab`, which is useful for validating that a
    /// document's context covers every term it uses.
    pub vocab: Action,
}

impl Options {
    /// Returns these options with `override_protected` set to `true`.
    #[must_use]
    pub fn with_override(&self) -> Options {
        let mut opt = *self;
        opt.override_protected = true;
        opt
    }

    /// Returns these options with `override_protected` set to `false`.
    #[must_use]
    pub fn with_no_override(&self) -> Options {
        let mut opt = *self;
        opt.override_protected = false;
        opt
    }

    /// Returns these options with `propagate` set to `false`.
    #[must_use]
    pub fn without_propagation(&self) -> Options {
        let mut opt = *self;
        opt.propagate = false;
        opt
    }
}

impl Default for Options {
    fn default() -> Options {
        Options {
            processing_mode: ProcessingMode::default(),
            override_protected: false,
            propagate: true,
            vocab: Action::Keep,
        }
    }
}
