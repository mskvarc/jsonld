use crate::{
    Context,
    ExpandedDocument,
    Loader,
    ProcessingMode,
    compaction::{self, Compact},
    context_processing::{self, Process},
    expansion,
    flattening::NodeMapError,
    syntax::ErrorCode,
};
use iri_rs::IriBuf;
use jsonld_core::{Document, LoadError, RdfQuads, RemoteContextReference, rdf::RdfDirection, warning};
use rdfx::{
    BlankIdBuf,
    LocalGenerator,
    vocabulary::{self, Vocabulary, VocabularyMut},
};
use std::hash::Hash;

mod remote_document;

/// JSON-LD Processor options.
#[derive(Clone)]
pub struct Options<I = IriBuf> {
    /// The base IRI to use when expanding or compacting the document.
    ///
    /// If set, this overrides the input document's IRI.
    pub base: Option<I>,

    /// If set to true, the JSON-LD processor replaces arrays with just one element with that element during compaction.
    ///
    /// If set to false, all arrays will remain arrays even if they have just one element.
    ///
    /// Defaults to `true`.
    pub compact_arrays: bool,

    /// Determines if IRIs are compacted relative to the base option or document
    /// location when compacting.
    ///
    /// Defaults to `true`.
    pub compact_to_relative: bool,

    /// A context that is used to initialize the active context when expanding a document.
    pub expand_context: Option<RemoteContextReference<I>>,

    /// If set to `true`, certain algorithm processing steps where indicated are
    /// ordered lexicographically.
    ///
    /// If `false`, order is not considered in processing.
    ///
    /// Defaults to `false`.
    pub ordered: bool,

    /// Sets the processing mode.
    ///
    /// Defaults to `ProcessingMode::JsonLd1_1`.
    pub processing_mode: ProcessingMode,

    /// Determines how value objects containing a base direction are transformed
    /// to and from RDF.
    ///
    ///   - If set to [`RdfDirection::I18nDatatype`], an RDF literal is
    ///     generated using a datatype IRI based on
    ///     <https://www.w3.org/ns/i18n#> with both the language tag (if
    ///     present) and base direction encoded. When transforming from RDF,
    ///     this datatype is decoded to create a value object containing
    ///     `@language` (if present) and `@direction`.
    ///   - If set to [`RdfDirection::CompoundLiteral`], a blank node is emitted
    ///     instead of a literal, where the blank node is the subject of
    ///     `rdf:value`, `rdf:direction`, and `rdf:language` (if present)
    ///     properties. When transforming from RDF, this object is decoded to
    ///     create a value object containing `@language` (if present) and
    ///     `@direction`.
    pub rdf_direction: Option<RdfDirection>,

    /// If set to `true`, the JSON-LD processor may emit blank nodes for triple
    /// predicates, otherwise they will be omitted.
    /// See <https://www.w3.org/TR/rdf11-concepts/>.
    ///
    /// The use of blank node identifiers to label properties is obsolete, and
    /// may be removed in a future version of JSON-LD, as is the support for
    /// generalized RDF Datasets and thus this option
    /// may be also be removed.
    pub produce_generalized_rdf: bool,

    /// Term expansion policy, passed to the document expansion algorithm.
    pub expansion_policy: expansion::Policy,

    /// Whether an `@id` value or the value of an `@id`-typed term may be
    /// compacted to a compact IRI, as
    /// [`compaction::Options::identifiers_as_compact_iris`] describes.
    ///
    /// Defaults to `true`.
    pub identifiers_as_compact_iris: bool,
}

impl<I> Options<I> {
    /// Returns these options with the `ordered` flag set to `false`.
    ///
    /// This means entries will not be ordered by keys before being processed.
    #[must_use]
    pub fn unordered(self) -> Self {
        Self { ordered: false, ..self }
    }

    /// Returns these options with the `expand_context` set to the given
    /// `context`.
    #[must_use]
    pub fn with_expand_context(self, context: RemoteContextReference<I>) -> Self {
        Self {
            expand_context: Some(context),
            ..self
        }
    }

    /// Builds options for the context processing algorithm from these options.
    pub fn context_processing_options(&self) -> context_processing::Options {
        context_processing::Options {
            processing_mode: self.processing_mode,
            ..Default::default()
        }
    }

    /// Builds options for the expansion algorithm from these options.
    pub fn expansion_options(&self) -> expansion::Options {
        expansion::Options {
            processing_mode: self.processing_mode,
            ordered: self.ordered,
            policy: self.expansion_policy,
        }
    }

    /// Builds options for the compaction algorithm from these options.
    pub fn compaction_options(&self) -> compaction::Options {
        compaction::Options {
            processing_mode: self.processing_mode,
            compact_to_relative: self.compact_to_relative,
            compact_arrays: self.compact_arrays,
            ordered: self.ordered,
            identifiers_as_compact_iris: self.identifiers_as_compact_iris,
        }
    }
}

impl<I> Default for Options<I> {
    fn default() -> Self {
        Self {
            base: None,
            compact_arrays: true,
            compact_to_relative: true,
            expand_context: None,
            ordered: false,
            processing_mode: ProcessingMode::JsonLd1_1,
            rdf_direction: None,
            produce_generalized_rdf: false,
            expansion_policy: expansion::Policy::default(),
            identifiers_as_compact_iris: true,
        }
    }
}

/// Error that can be raised by the [`JsonLdProcessor::expand`] function.
///
/// Each failure has a single representation: loading the input document is
/// [`Self::Loading`], and a context the processor applies before expanding,
/// the `expandContext` option or the one a `Link` header names, fails as
/// [`Self::ContextProcessing`] whether it could not be loaded or not
/// processed, as a remote `@context` of the document itself does inside
/// [`Self::Expansion`].
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ExpandError<E = std::convert::Infallible> {
    /// Document expansion failed.
    #[error(transparent)]
    Expansion(expansion::Error<E>),

    /// Loading or processing the `expandContext` option, or the context a
    /// `Link` header of the document names, failed.
    #[error(transparent)]
    ContextProcessing(context_processing::Error<E>),

    /// Loading the input document failed.
    #[error(transparent)]
    Loading(#[from] LoadError<E>),
}

impl<E> ExpandError<E> {
    /// Returns the code of this error.
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::Expansion(e) => e.code(),
            Self::ContextProcessing(e) => e.code(),
            Self::Loading(e) => e.code(),
        }
    }

    /// The context processing failure this error is or wraps, wherever the
    /// operation met it: a context the document names, one given to the
    /// operation, or a scoped context met on the way.
    #[must_use]
    pub fn context_processing_error(&self) -> Option<&context_processing::Error<E>> {
        match self {
            Self::ContextProcessing(error) | Self::Expansion(expansion::Error::ContextProcessing(error)) => Some(error),
            Self::Expansion(_) | Self::Loading(_) => None,
        }
    }
}

impl<E> From<expansion::Error<E>> for ExpandError<E> {
    fn from(e: expansion::Error<E>) -> Self {
        Self::Expansion(e)
    }
}

impl<E> From<context_processing::Error<E>> for ExpandError<E> {
    fn from(e: context_processing::Error<E>) -> Self {
        Self::ContextProcessing(e)
    }
}

/// Result returned by the [`JsonLdProcessor::expand`] function.
pub type ExpandResult<I, B, E> = Result<ExpandedDocument<I, B>, ExpandError<E>>;

/// Result returned by the [`JsonLdProcessor::into_document`] function.
pub type IntoDocumentResult<I, B, E> = Result<Document<I, B>, ExpandError<E>>;

/// Error that can be raised by the [`JsonLdProcessor::compact`] function.
///
/// Compaction expands its input first, as the specification's `compact()`
/// does, so loading the input document fails as [`Self::Expand`]. The context
/// to compact with fails as [`Self::ContextProcessing`] whether it could not
/// be loaded or not processed.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum CompactError<E = std::convert::Infallible> {
    /// Loading or expanding the input document failed.
    #[error(transparent)]
    Expand(ExpandError<E>),

    /// Loading or processing the context to compact with failed.
    #[error(transparent)]
    ContextProcessing(context_processing::Error<E>),

    /// Document compaction failed.
    #[error(transparent)]
    Compaction(compaction::Error<E>),
}

impl<E> CompactError<E> {
    /// Returns the code of this error.
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::Expand(e) => e.code(),
            Self::ContextProcessing(e) => e.code(),
            Self::Compaction(e) => e.code(),
        }
    }

    /// The context processing failure this error is or wraps, wherever the
    /// operation met it: a context the document names, one given to the
    /// operation, or a scoped context met on the way.
    #[must_use]
    pub fn context_processing_error(&self) -> Option<&context_processing::Error<E>> {
        match self {
            Self::ContextProcessing(error) | Self::Compaction(compaction::Error::ContextProcessing(error)) => Some(error),
            Self::Expand(error) => error.context_processing_error(),
            Self::Compaction(_) => None,
        }
    }
}

impl<E> From<ExpandError<E>> for CompactError<E> {
    fn from(e: ExpandError<E>) -> Self {
        Self::Expand(e)
    }
}

impl<E> From<context_processing::Error<E>> for CompactError<E> {
    fn from(e: context_processing::Error<E>) -> Self {
        Self::ContextProcessing(e)
    }
}

impl<E> From<compaction::Error<E>> for CompactError<E> {
    fn from(e: compaction::Error<E>) -> Self {
        Self::Compaction(e)
    }
}

/// Result of the [`JsonLdProcessor::compact`] function.
pub type CompactResult<E> = Result<jstrict::Value, CompactError<E>>;

/// Error that can be raised by the [`JsonLdProcessor::flatten`] function.
///
/// Flattening expands its input first, so loading the input document fails
/// as [`Self::Expand`].
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum FlattenError<I, B, E = std::convert::Infallible> {
    #[error(transparent)]
    /// Loading or expanding the input document failed.
    Expand(ExpandError<E>),

    #[error(transparent)]
    /// Compacting the flattened document with the given context failed.
    ///
    /// Never a [`CompactError::Expand`]: the flattened document is compacted
    /// as it is, without being expanded again.
    Compact(CompactError<E>),

    #[error(transparent)]
    /// Flattening the expanded document failed: a node was given conflicting
    /// indexes, or a blank node identifier could not be generated.
    Flattening(NodeMapError<I, B>),
}

impl<I, B, E> FlattenError<I, B, E> {
    /// Returns the code of this error.
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::Expand(e) => e.code(),
            Self::Compact(e) => e.code(),
            Self::Flattening(e) => e.code(),
        }
    }

    /// The context processing failure this error is or wraps, wherever the
    /// operation met it: a context the document names, one given to the
    /// operation, or a scoped context met on the way.
    #[must_use]
    pub fn context_processing_error(&self) -> Option<&context_processing::Error<E>> {
        match self {
            Self::Expand(error) => error.context_processing_error(),
            Self::Compact(error) => error.context_processing_error(),
            Self::Flattening(_) => None,
        }
    }
}

impl<I, B, E> From<ExpandError<E>> for FlattenError<I, B, E> {
    fn from(e: ExpandError<E>) -> Self {
        Self::Expand(e)
    }
}

impl<I, B, E> From<CompactError<E>> for FlattenError<I, B, E> {
    fn from(e: CompactError<E>) -> Self {
        Self::Compact(e)
    }
}

impl<I, B, E> From<NodeMapError<I, B>> for FlattenError<I, B, E> {
    fn from(e: NodeMapError<I, B>) -> Self {
        Self::Flattening(e)
    }
}

/// Result of the [`JsonLdProcessor::flatten`] function.
pub type FlattenResult<I, B, E> = Result<jstrict::Value, FlattenError<I, B, E>>;

/// Error that can be raised by the [`JsonLdProcessor::to_rdf`] function.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ToRdfError<E = std::convert::Infallible> {
    /// Loading or expanding the input document failed.
    #[error(transparent)]
    Expand(ExpandError<E>),
}

impl<E> ToRdfError<E> {
    /// Returns the code of this error.
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::Expand(e) => e.code(),
        }
    }
}

impl<E> From<ExpandError<E>> for ToRdfError<E> {
    fn from(e: ExpandError<E>) -> Self {
        Self::Expand(e)
    }
}

/// Error that can be raised by the [`JsonLdProcessor::to_rdf`] function.
pub type ToRdfResult<V, G, E> = Result<ToRdf<V, G>, ToRdfError<E>>;

/// Result of the [`JsonLdProcessor::compare`] function.
pub type CompareResult<E> = Result<bool, ExpandError<E>>;

/// Umbrella error covering every JSON-LD processing failure.
///
/// It converts from the error of each [`JsonLdProcessor`] operation, and
/// names what failed rather than which operation it failed in: an expansion
/// failure is [`Self::Expansion`] whether it stopped an expansion, a
/// compaction, a flattening or an RDF serialization.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum JsonLdError<E = std::convert::Infallible> {
    #[error(transparent)]
    /// Loading the input document failed.
    Loading(LoadError<E>),

    #[error(transparent)]
    /// Loading or processing a context given to the processor failed: the
    /// `expandContext` option, the context a `Link` header names, or the
    /// context to compact with.
    ContextProcessing(context_processing::Error<E>),

    #[error(transparent)]
    /// Document expansion failed.
    Expansion(expansion::Error<E>),

    #[error(transparent)]
    /// Document compaction failed.
    Compaction(compaction::Error<E>),

    #[error(transparent)]
    /// Flattening the expanded document failed.
    Flattening(NodeMapError<IriBuf, BlankIdBuf>),
}

impl<E> JsonLdError<E> {
    /// Returns the code of this error.
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::Loading(e) => e.code(),
            Self::ContextProcessing(e) => e.code(),
            Self::Expansion(e) => e.code(),
            Self::Compaction(e) => e.code(),
            Self::Flattening(e) => e.code(),
        }
    }

    /// The context processing failure this error is or wraps, wherever the
    /// operation met it: a context the document names, one given to the
    /// operation, or a scoped context met on the way.
    #[must_use]
    pub fn context_processing_error(&self) -> Option<&context_processing::Error<E>> {
        match self {
            Self::ContextProcessing(error)
            | Self::Expansion(expansion::Error::ContextProcessing(error))
            | Self::Compaction(compaction::Error::ContextProcessing(error)) => Some(error),
            Self::Loading(_) | Self::Expansion(_) | Self::Compaction(_) | Self::Flattening(_) => None,
        }
    }
}

impl<E> From<ExpandError<E>> for JsonLdError<E> {
    fn from(e: ExpandError<E>) -> Self {
        match e {
            ExpandError::Expansion(e) => Self::Expansion(e),
            ExpandError::ContextProcessing(e) => Self::ContextProcessing(e),
            ExpandError::Loading(e) => Self::Loading(e),
        }
    }
}

impl<E> From<CompactError<E>> for JsonLdError<E> {
    fn from(e: CompactError<E>) -> Self {
        match e {
            CompactError::Expand(e) => e.into(),
            CompactError::ContextProcessing(e) => Self::ContextProcessing(e),
            CompactError::Compaction(e) => Self::Compaction(e),
        }
    }
}

impl<E> From<FlattenError<IriBuf, BlankIdBuf, E>> for JsonLdError<E> {
    fn from(e: FlattenError<IriBuf, BlankIdBuf, E>) -> Self {
        match e {
            FlattenError::Expand(e) => e.into(),
            FlattenError::Compact(e) => e.into(),
            FlattenError::Flattening(e) => Self::Flattening(e),
        }
    }
}

impl<E> From<ToRdfError<E>> for JsonLdError<E> {
    fn from(e: ToRdfError<E>) -> Self {
        match e {
            ToRdfError::Expand(e) => e.into(),
        }
    }
}

/// Application Programming Interface.
///
/// The `JsonLdProcessor` interface is the high-level programming structure that
/// developers use to access the JSON-LD transformation methods.
///
/// It is notably implemented for the [`RemoteDocument`](crate::RemoteDocument)
/// and [`RemoteDocumentReference`](crate::RemoteDocumentReference) types.
///
/// # Methods naming
///
/// Each processing function is declined in four variants depending on your
/// needs, with the following suffix convention:
///
///   - `_full`: function with all the possible options. This is the only way
///     to specify a custom warning handler.
///   - `_with`: allows passing a custom [`Vocabulary`].
///   - `_using`: allows passing custom [`Options`].
///   - `_with_using`: allows passing both a custom [`Vocabulary`] and
///     custom [`Options`].
///   - no suffix: minimum parameters. No custom vocabulary: [`IriBuf`] and
///     [`BlankIdBuf`] must be used as IRI and blank node id respectively.
///
/// [`IriBuf`]: iri_rs::IriBuf
/// [`BlankIdBuf`]: rdfx::BlankIdBuf
/// [`Vocabulary`]: rdfx::vocabulary::Vocabulary
///
/// # Example
///
/// ```
/// use iri_rs::{iri, IriBuf};
/// use jsonld::{JsonLdProcessor, RemoteDocumentReference};
///
/// # #[tokio::main]
/// # async fn main() {
/// let input = RemoteDocumentReference::iri(IriBuf::from(iri!("https://example.com/sample.jsonld")));
///
/// // Use `FsLoader` to redirect any URL starting with `https://example.com/` to
/// // the local `example` directory. No HTTP query.
/// let mut loader = jsonld::FsLoader::default();
/// loader.mount(IriBuf::from(iri!("https://example.com/")), "examples");
///
/// let expanded = input.expand(&loader)
///   .await
///   .expect("expansion failed");
/// # }
/// ```
pub trait JsonLdProcessor<Iri>: Sized {
    /// Compare this document against `other` with a custom vocabulary using the
    /// given `options` and warnings handler.
    ///
    /// # Example
    ///
    /// ```
    /// use iri_rs::{iri, IriBuf};
    /// use jsonld::{JsonLdProcessor, Options, RemoteDocumentReference, warning};
    /// use rdfx::vocabulary::{IriVocabularyMut, IndexVocabulary};
    ///
    /// # #[tokio::main]
    /// # async fn main() {
    /// let mut vocabulary: IndexVocabulary = IndexVocabulary::new();
    ///
    /// let iri = vocabulary.insert(iri!("https://example.com/sample.jsonld"));
    /// let input1 = RemoteDocumentReference::iri(iri);
    /// let input2 = RemoteDocumentReference::iri(iri);
    ///
    /// // Use `FsLoader` to redirect any URL starting with `https://example.com/` to
    /// // the local `example` directory. No HTTP query.
    /// let mut loader = jsonld::FsLoader::default();
    /// loader.mount(IriBuf::from(iri!("https://example.com/")), "examples");
    ///  
    /// assert!(input1.compare_full(
    ///   &input2,
    ///   &mut vocabulary,
    ///   &loader,
    ///   Options::default(),
    ///   warning::TracingWith
    /// ).await.expect("comparison failed"));
    /// # }
    /// ```
    async fn compare_full<N, L>(
        &self,
        other: &Self,
        vocabulary: &mut N,
        loader: &L,
        options: Options<Iri>,
        warnings: impl context_processing::WarningHandler<N> + expansion::WarningHandler<N>,
    ) -> CompareResult<L::Error>
    where
        N: VocabularyMut<Iri = Iri>,
        Iri: Clone + Eq + Hash,
        L: Loader,
        N::BlankId: Clone + Eq + Hash;

    /// Compare this document against `other` with a custom vocabulary using the
    /// given `options`.
    ///
    /// Warnings are reported as `tracing` events.
    ///
    /// # Example
    ///
    /// ```
    /// use iri_rs::{iri, IriBuf};
    /// use jsonld::{JsonLdProcessor, Options, RemoteDocumentReference};
    /// use rdfx::vocabulary::{IriVocabularyMut, IndexVocabulary};
    ///
    /// # #[tokio::main]
    /// # async fn main() {
    /// let mut vocabulary: IndexVocabulary = IndexVocabulary::new();
    ///
    /// let iri = vocabulary.insert(iri!("https://example.com/sample.jsonld"));
    /// let input1 = RemoteDocumentReference::iri(iri);
    /// let input2 = RemoteDocumentReference::iri(iri);
    ///
    /// // Use `FsLoader` to redirect any URL starting with `https://example.com/` to
    /// // the local `example` directory. No HTTP query.
    /// let mut loader = jsonld::FsLoader::default();
    /// loader.mount(IriBuf::from(iri!("https://example.com/")), "examples");
    ///  
    /// assert!(input1.compare_with_using(
    ///   &input2,
    ///   &mut vocabulary,
    ///   &loader,
    ///   Options::default()
    /// ).await.expect("comparison failed"));
    /// # }
    /// ```
    async fn compare_with_using<'a, N, L>(&'a self, other: &'a Self, vocabulary: &'a mut N, loader: &'a L, options: Options<Iri>) -> CompareResult<L::Error>
    where
        N: VocabularyMut<Iri = Iri>,
        Iri: Clone + Eq + Hash,
        L: Loader,
        N::BlankId: 'a + Clone + Eq + Hash,
    {
        self.compare_full(other, vocabulary, loader, options, warning::TracingWith).await
    }

    /// Compare this document against `other` with a custom vocabulary.
    ///
    /// Default options are used.
    /// Warnings are reported as `tracing` events.
    ///
    /// # Example
    ///
    /// ```
    /// use iri_rs::{iri, IriBuf};
    /// use jsonld::{JsonLdProcessor, Options, RemoteDocumentReference};
    /// use rdfx::vocabulary::{IriVocabularyMut, IndexVocabulary};
    ///
    /// # #[tokio::main]
    /// # async fn main() {
    /// let mut vocabulary: IndexVocabulary = IndexVocabulary::new();
    ///
    /// let iri = vocabulary.insert(iri!("https://example.com/sample.jsonld"));
    /// let input1 = RemoteDocumentReference::iri(iri);
    /// let input2 = RemoteDocumentReference::iri(iri);
    ///
    /// // Use `FsLoader` to redirect any URL starting with `https://example.com/` to
    /// // the local `example` directory. No HTTP query.
    /// let mut loader = jsonld::FsLoader::default();
    /// loader.mount(IriBuf::from(iri!("https://example.com/")), "examples");
    ///  
    /// assert!(input1.compare_with(
    ///   &input2,
    ///   &mut vocabulary,
    ///   &loader
    /// ).await.expect("comparison failed"));
    /// # }
    /// ```
    async fn compare_with<'a, N, L>(&'a self, other: &'a Self, vocabulary: &'a mut N, loader: &'a L) -> CompareResult<L::Error>
    where
        N: VocabularyMut<Iri = Iri>,
        Iri: Clone + Eq + Hash,
        L: Loader,
        N::BlankId: 'a + Clone + Eq + Hash,
    {
        self.compare_with_using(other, vocabulary, loader, Options::default()).await
    }

    /// Compare this document against `other` using the given `options`.
    ///
    /// Warnings are reported as `tracing` events.
    ///
    /// # Example
    ///
    /// ```
    /// use iri_rs::{iri, IriBuf};
    /// use jsonld::{JsonLdProcessor, Options, RemoteDocumentReference};
    ///
    /// # #[tokio::main]
    /// # async fn main() {
    /// let iri = IriBuf::from(iri!("https://example.com/sample.jsonld"));
    /// let input1 = RemoteDocumentReference::iri(iri.clone());
    /// let input2 = RemoteDocumentReference::iri(iri);
    ///
    /// // Use `FsLoader` to redirect any URL starting with `https://example.com/` to
    /// // the local `example` directory. No HTTP query.
    /// let mut loader = jsonld::FsLoader::default();
    /// loader.mount(IriBuf::from(iri!("https://example.com/")), "examples");
    ///  
    /// assert!(input1.compare_using(
    ///   &input2,
    ///   &loader,
    ///   Options::default()
    /// ).await.expect("comparison failed"));
    /// # }
    /// ```
    async fn compare_using<'a, L>(&'a self, other: &'a Self, loader: &'a L, options: Options<Iri>) -> CompareResult<L::Error>
    where
        (): VocabularyMut<Iri = Iri>,
        Iri: Clone + Eq + Hash,
        L: Loader,
    {
        self.compare_with_using(other, rdfx::vocabulary::no_vocabulary_mut(), loader, options).await
    }

    /// Compare this document against `other` with a custom vocabulary.
    ///
    /// Default options are used.
    /// Warnings are reported as `tracing` events.
    ///
    /// # Example
    ///
    /// ```
    /// use iri_rs::{iri, IriBuf};
    /// use jsonld::{JsonLdProcessor, Options, RemoteDocumentReference};
    ///
    /// # #[tokio::main]
    /// # async fn main() {
    /// let iri = IriBuf::from(iri!("https://example.com/sample.jsonld"));
    /// let input1 = RemoteDocumentReference::iri(iri.clone());
    /// let input2 = RemoteDocumentReference::iri(iri);
    ///
    /// // Use `FsLoader` to redirect any URL starting with `https://example.com/` to
    /// // the local `example` directory. No HTTP query.
    /// let mut loader = jsonld::FsLoader::default();
    /// loader.mount(IriBuf::from(iri!("https://example.com/")), "examples");
    ///  
    /// assert!(input1.compare(
    ///   &input2,
    ///   &loader
    /// ).await.expect("comparison failed"));
    /// # }
    /// ```
    async fn compare<'a, L>(&'a self, other: &'a Self, loader: &'a L) -> CompareResult<L::Error>
    where
        (): VocabularyMut<Iri = Iri>,
        Iri: Clone + Eq + Hash,
        L: Loader,
    {
        self.compare_with(other, rdfx::vocabulary::no_vocabulary_mut(), loader).await
    }

    /// Expand the document with the given `vocabulary` and `loader`, using
    /// the given `options` and warning handler.
    ///
    /// On success, the result is an [`ExpandedDocument`].
    ///
    /// # Example
    ///
    /// ```
    /// use iri_rs::{iri, IriBuf};
    /// use jsonld::{JsonLdProcessor, Options, RemoteDocumentReference, warning};
    /// use rdfx::vocabulary::{IriVocabularyMut, IndexVocabulary};
    /// # #[tokio::main]
    /// # async fn main() {
    /// // Creates the vocabulary that will map each `rdfx::vocabulary::Index`
    /// // to an actual `IriBuf`.
    /// let mut vocabulary: IndexVocabulary = IndexVocabulary::new();
    ///
    /// let iri_index = vocabulary.insert(iri!("https://example.com/sample.jsonld"));
    /// let input = RemoteDocumentReference::iri(iri_index);
    ///
    /// // Use `FsLoader` to redirect any URL starting with `https://example.com/` to
    /// // the local `example` directory. No HTTP query.
    /// let mut loader = jsonld::FsLoader::default();
    /// loader.mount(IriBuf::from(iri!("https://example.com/")), "examples");
    ///
    /// let expanded = input
    ///   .expand_full(
    ///     &mut vocabulary,
    ///     &loader,
    ///     Options::default(),
    ///     warning::TracingWith
    ///   )
    ///   .await
    ///   .expect("expansion failed");
    /// # }
    /// ```
    async fn expand_full<N, L>(
        &self,
        vocabulary: &mut N,
        loader: &L,
        options: Options<Iri>,
        warnings: impl context_processing::WarningHandler<N> + expansion::WarningHandler<N>,
    ) -> ExpandResult<Iri, N::BlankId, L::Error>
    where
        N: VocabularyMut<Iri = Iri>,
        Iri: Clone + Eq + Hash,
        L: Loader,
        N::BlankId: Clone + Eq + Hash;

    /// Expand the document with the given `vocabulary` and `loader`, using
    /// the given `options`.
    ///
    /// Warnings are reported as `tracing` events.
    /// On success, the result is an [`ExpandedDocument`].
    ///
    /// # Example
    ///
    /// ```
    /// use iri_rs::{iri, IriBuf};
    /// use jsonld::{JsonLdProcessor, Options, RemoteDocumentReference, warning};
    /// use rdfx::vocabulary::{IriVocabularyMut, IndexVocabulary};
    /// # #[tokio::main]
    /// # async fn main() {
    /// // Creates the vocabulary that will map each `rdfx::vocabulary::Index`
    /// // to an actual `IriBuf`.
    /// let mut vocabulary: IndexVocabulary = IndexVocabulary::new();
    ///
    /// let iri_index = vocabulary.insert(iri!("https://example.com/sample.jsonld"));
    /// let input = RemoteDocumentReference::iri(iri_index);
    ///
    /// // Use `FsLoader` to redirect any URL starting with `https://example.com/` to
    /// // the local `example` directory. No HTTP query.
    /// let mut loader = jsonld::FsLoader::default();
    /// loader.mount(IriBuf::from(iri!("https://example.com/")), "examples");
    ///
    /// let expanded = input
    ///   .expand_with_using(
    ///     &mut vocabulary,
    ///     &loader,
    ///     Options::default()
    ///   )
    ///   .await
    ///   .expect("expansion failed");
    /// # }
    /// ```
    async fn expand_with_using<'a, N, L>(&'a self, vocabulary: &'a mut N, loader: &'a L, options: Options<Iri>) -> ExpandResult<Iri, N::BlankId, L::Error>
    where
        N: VocabularyMut<Iri = Iri>,
        Iri: Clone + Eq + Hash,
        L: Loader,
        N::BlankId: 'a + Clone + Eq + Hash,
    {
        self.expand_full(vocabulary, loader, options, warning::TracingWith).await
    }

    /// Expand the document with the given `vocabulary` and `loader`.
    ///
    /// Default options are used.
    /// Warnings are reported as `tracing` events.
    /// On success, the result is an [`ExpandedDocument`].
    ///
    /// # Example
    ///
    /// ```
    /// use iri_rs::{iri, IriBuf};
    /// use jsonld::{JsonLdProcessor, Options, RemoteDocumentReference, warning};
    /// use rdfx::vocabulary::{IriVocabularyMut, IndexVocabulary};
    /// # #[tokio::main]
    /// # async fn main() {
    /// // Creates the vocabulary that will map each `rdfx::vocabulary::Index`
    /// // to an actual `IriBuf`.
    /// let mut vocabulary: IndexVocabulary = IndexVocabulary::new();
    ///
    /// let iri_index = vocabulary.insert(iri!("https://example.com/sample.jsonld"));
    /// let input = RemoteDocumentReference::iri(iri_index);
    ///
    /// // Use `FsLoader` to redirect any URL starting with `https://example.com/` to
    /// // the local `example` directory. No HTTP query.
    /// let mut loader = jsonld::FsLoader::default();
    /// loader.mount(IriBuf::from(iri!("https://example.com/")), "examples");
    ///
    /// let expanded = input
    ///   .expand_with(
    ///     &mut vocabulary,
    ///     &loader
    ///   )
    ///   .await
    ///   .expect("expansion failed");
    /// # }
    /// ```
    async fn expand_with<'a, N, L>(&'a self, vocabulary: &'a mut N, loader: &'a L) -> ExpandResult<Iri, N::BlankId, L::Error>
    where
        N: VocabularyMut<Iri = Iri>,
        Iri: Clone + Eq + Hash,
        L: Loader,
        N::BlankId: 'a + Clone + Eq + Hash,
    {
        self.expand_with_using(vocabulary, loader, Options::default()).await
    }

    /// Expand the document with the given `loader` using the given `options`.
    ///
    /// Warnings are reported as `tracing` events.
    /// On success, the result is an [`ExpandedDocument`].
    ///
    /// # Example
    ///
    /// ```
    /// use iri_rs::{iri, IriBuf};
    /// use jsonld::{JsonLdProcessor, Options, RemoteDocumentReference, warning};
    ///
    /// # #[tokio::main]
    /// # async fn main() {
    /// let iri = IriBuf::from(iri!("https://example.com/sample.jsonld"));
    /// let input = RemoteDocumentReference::iri(iri);
    ///
    /// // Use `FsLoader` to redirect any URL starting with `https://example.com/` to
    /// // the local `example` directory. No HTTP query.
    /// let mut loader = jsonld::FsLoader::default();
    /// loader.mount(IriBuf::from(iri!("https://example.com/")), "examples");
    ///
    /// let expanded = input
    ///   .expand_using(
    ///     &loader,
    ///     Options::default()
    ///   )
    ///   .await
    ///   .expect("expansion failed");
    /// # }
    /// ```
    async fn expand_using<'a, L>(&'a self, loader: &'a L, options: Options<Iri>) -> ExpandResult<Iri, BlankIdBuf, L::Error>
    where
        (): VocabularyMut<Iri = Iri>,
        Iri: Clone + Eq + Hash,
        L: Loader,
    {
        self.expand_with_using(vocabulary::no_vocabulary_mut(), loader, options).await
    }

    /// Expand the document with the given `loader`.
    ///
    /// Default options are used.
    /// Warnings are reported as `tracing` events.
    /// On success, the result is an [`ExpandedDocument`].
    ///
    /// # Example
    ///
    /// ```
    /// use iri_rs::{iri, IriBuf};
    /// use jsonld::{JsonLdProcessor, Options, RemoteDocumentReference, warning};
    ///
    /// # #[tokio::main]
    /// # async fn main() {
    /// let iri = IriBuf::from(iri!("https://example.com/sample.jsonld"));
    /// let input = RemoteDocumentReference::iri(iri);
    ///
    /// // Use `FsLoader` to redirect any URL starting with `https://example.com/` to
    /// // the local `example` directory. No HTTP query.
    /// let mut loader = jsonld::FsLoader::default();
    /// loader.mount(IriBuf::from(iri!("https://example.com/")), "examples");
    ///
    /// let expanded = input
    ///   .expand(&loader)
    ///   .await
    ///   .expect("expansion failed");
    /// # }
    /// ```
    async fn expand<'a, L>(&'a self, loader: &'a L) -> ExpandResult<Iri, BlankIdBuf, L::Error>
    where
        (): VocabularyMut<Iri = Iri>,
        Iri: Clone + Eq + Hash,
        L: Loader,
    {
        self.expand_with(vocabulary::no_vocabulary_mut(), loader).await
    }

    /// Consumes this `JsonLdProcessor`, returning its document full.
    async fn into_document_full<'a, N, L>(
        self,
        vocabulary: &'a mut N,
        loader: &'a L,
        options: Options<Iri>,
        warnings: impl 'a + context_processing::WarningHandler<N> + expansion::WarningHandler<N>,
    ) -> IntoDocumentResult<Iri, N::BlankId, L::Error>
    where
        N: VocabularyMut<Iri = Iri>,
        Iri: 'a + Clone + Eq + Hash,
        L: Loader,
        N::BlankId: 'a + Clone + Eq + Hash;

    /// Consumes this `JsonLdProcessor`, returning its document with using.
    async fn into_document_with_using<'a, N, L>(
        self,
        vocabulary: &'a mut N,
        loader: &'a L,
        options: Options<Iri>,
    ) -> IntoDocumentResult<Iri, N::BlankId, L::Error>
    where
        N: VocabularyMut<Iri = Iri>,
        Iri: 'a + Clone + Eq + Hash,
        L: Loader,
        N::BlankId: 'a + Clone + Eq + Hash,
    {
        self.into_document_full(vocabulary, loader, options, warning::TracingWith).await
    }

    /// Consumes this `JsonLdProcessor`, returning its document with.
    async fn into_document_with<'a, N, L>(self, vocabulary: &'a mut N, loader: &'a L) -> IntoDocumentResult<Iri, N::BlankId, L::Error>
    where
        N: VocabularyMut<Iri = Iri>,
        Iri: 'a + Clone + Eq + Hash,
        L: Loader,
        N::BlankId: 'a + Clone + Eq + Hash,
    {
        self.into_document_with_using(vocabulary, loader, Options::default()).await
    }

    /// Consumes this `JsonLdProcessor`, returning its document.
    async fn into_document<'a, L>(self, loader: &'a L) -> IntoDocumentResult<Iri, BlankIdBuf, L::Error>
    where
        (): VocabularyMut<Iri = Iri>,
        Iri: 'a + Clone + Eq + Hash,
        L: Loader,
    {
        self.into_document_with(vocabulary::no_vocabulary_mut(), loader).await
    }

    /// Compact the document relative to `context` with the given `vocabulary`
    /// and `loader`, using the given `options` and warning handler.
    ///
    /// On success, the result is a [`jstrict::Value`].
    ///
    /// # Example
    ///
    /// ```
    /// use iri_rs::{iri, IriBuf};
    /// use jsonld::{JsonLdProcessor, Options, RemoteDocumentReference, RemoteContextReference, warning};
    /// use rdfx::vocabulary::{IriVocabularyMut, IndexVocabulary};
    /// # #[tokio::main]
    /// # async fn main() {
    /// // Creates the vocabulary that will map each `rdfx::vocabulary::Index`
    /// // to an actual `IriBuf`.
    /// let mut vocabulary: IndexVocabulary = IndexVocabulary::new();
    ///
    /// let iri_index = vocabulary.insert(iri!("https://example.com/sample.jsonld"));
    /// let input = RemoteDocumentReference::iri(iri_index);
    ///
    /// let context_iri_index = vocabulary.insert(iri!("https://example.com/context.jsonld"));
    /// let context = RemoteContextReference::iri(context_iri_index);
    ///
    /// // Use `FsLoader` to redirect any URL starting with `https://example.com/` to
    /// // the local `example` directory. No HTTP query.
    /// let mut loader = jsonld::FsLoader::default();
    /// loader.mount(IriBuf::from(iri!("https://example.com/")), "examples");
    ///
    /// let compact = input
    ///   .compact_full(
    ///     &mut vocabulary,
    ///     context,
    ///     &loader,
    ///     Options::default(),
    ///     warning::TracingWith
    ///   )
    ///   .await
    ///   .expect("compaction failed");
    /// # }
    /// ```
    async fn compact_full<'a, N, L>(
        &'a self,
        vocabulary: &'a mut N,
        context: RemoteContextReference<Iri>,
        loader: &'a L,
        options: Options<Iri>,
        warnings: impl 'a + context_processing::WarningHandler<N> + expansion::WarningHandler<N>,
    ) -> CompactResult<L::Error>
    where
        N: VocabularyMut<Iri = Iri>,
        Iri: Clone + Eq + Hash,
        L: Loader,
        N::BlankId: 'a + Clone + Eq + Hash;

    /// Compact the document relative to `context` with the given `vocabulary`
    /// and `loader`, using the given `options`.
    ///
    /// Warnings are reported as `tracing` events.
    /// On success, the result is a [`jstrict::Value`].
    ///
    /// # Example
    ///
    /// ```
    /// use iri_rs::{iri, IriBuf};
    /// use jsonld::{JsonLdProcessor, Options, RemoteDocumentReference, RemoteContextReference, warning};
    /// use rdfx::vocabulary::{IriVocabularyMut, IndexVocabulary};
    /// # #[tokio::main]
    /// # async fn main() {
    /// // Creates the vocabulary that will map each `rdfx::vocabulary::Index`
    /// // to an actual `IriBuf`.
    /// let mut vocabulary: IndexVocabulary = IndexVocabulary::new();
    ///
    /// let iri_index = vocabulary.insert(iri!("https://example.com/sample.jsonld"));
    /// let input = RemoteDocumentReference::iri(iri_index);
    ///
    /// let context_iri_index = vocabulary.insert(iri!("https://example.com/context.jsonld"));
    /// let context = RemoteContextReference::iri(context_iri_index);
    ///
    /// // Use `FsLoader` to redirect any URL starting with `https://example.com/` to
    /// // the local `example` directory. No HTTP query.
    /// let mut loader = jsonld::FsLoader::default();
    /// loader.mount(IriBuf::from(iri!("https://example.com/")), "examples");
    ///
    /// let compact = input
    ///   .compact_with_using(
    ///     &mut vocabulary,
    ///     context,
    ///     &loader,
    ///     Options::default()
    ///   )
    ///   .await
    ///   .expect("compaction failed");
    /// # }
    /// ```
    async fn compact_with_using<'a, N, L>(
        &'a self,
        vocabulary: &'a mut N,
        context: RemoteContextReference<Iri>,
        loader: &'a L,
        options: Options<Iri>,
    ) -> CompactResult<L::Error>
    where
        N: VocabularyMut<Iri = Iri>,
        Iri: Clone + Eq + Hash,
        L: Loader,
        N::BlankId: 'a + Clone + Eq + Hash,
    {
        self.compact_full(vocabulary, context, loader, options, warning::TracingWith).await
    }

    /// Compact the document relative to `context` with the given `vocabulary`
    /// and `loader`.
    ///
    /// Default options are used.
    /// Warnings are reported as `tracing` events.
    /// On success, the result is a [`jstrict::Value`].
    ///
    /// # Example
    ///
    /// ```
    /// use iri_rs::{iri, IriBuf};
    /// use jsonld::{JsonLdProcessor, Options, RemoteDocumentReference, RemoteContextReference, warning};
    /// use rdfx::vocabulary::{IriVocabularyMut, IndexVocabulary};
    /// # #[tokio::main]
    /// # async fn main() {
    /// // Creates the vocabulary that will map each `rdfx::vocabulary::Index`
    /// // to an actual `IriBuf`.
    /// let mut vocabulary: IndexVocabulary = IndexVocabulary::new();
    ///
    /// let iri_index = vocabulary.insert(iri!("https://example.com/sample.jsonld"));
    /// let input = RemoteDocumentReference::iri(iri_index);
    ///
    /// let context_iri_index = vocabulary.insert(iri!("https://example.com/context.jsonld"));
    /// let context = RemoteContextReference::iri(context_iri_index);
    ///
    /// // Use `FsLoader` to redirect any URL starting with `https://example.com/` to
    /// // the local `example` directory. No HTTP query.
    /// let mut loader = jsonld::FsLoader::default();
    /// loader.mount(IriBuf::from(iri!("https://example.com/")), "examples");
    ///
    /// let compact = input
    ///   .compact_with(
    ///     &mut vocabulary,
    ///     context,
    ///     &loader
    ///   )
    ///   .await
    ///   .expect("compaction failed");
    /// # }
    /// ```
    async fn compact_with<'a, N, L>(&'a self, vocabulary: &'a mut N, context: RemoteContextReference<Iri>, loader: &'a L) -> CompactResult<L::Error>
    where
        N: VocabularyMut<Iri = Iri>,
        Iri: Clone + Eq + Hash,
        L: Loader,
        N::BlankId: 'a + Clone + Eq + Hash,
    {
        self.compact_with_using(vocabulary, context, loader, Options::default()).await
    }

    /// Compact the document relative to `context` with the given `loader`,
    /// using the given `options`.
    ///
    /// Warnings are reported as `tracing` events.
    /// On success, the result is a [`jstrict::Value`].
    ///
    /// # Example
    ///
    /// ```
    /// use iri_rs::{iri, IriBuf};
    /// use jsonld::{JsonLdProcessor, Options, RemoteDocumentReference, RemoteContextReference, warning};
    ///
    /// # #[tokio::main]
    /// # async fn main() {
    /// let iri = IriBuf::from(iri!("https://example.com/sample.jsonld"));
    /// let input = RemoteDocumentReference::iri(iri);
    ///
    /// let context_iri = IriBuf::from(iri!("https://example.com/context.jsonld"));
    /// let context = RemoteContextReference::iri(context_iri);
    ///
    /// // Use `FsLoader` to redirect any URL starting with `https://example.com/` to
    /// // the local `example` directory. No HTTP query.
    /// let mut loader = jsonld::FsLoader::default();
    /// loader.mount(IriBuf::from(iri!("https://example.com/")), "examples");
    ///
    /// let compact = input
    ///   .compact_using(
    ///     context,
    ///     &loader,
    ///     Options::default()
    ///   )
    ///   .await
    ///   .expect("compaction failed");
    /// # }
    /// ```
    async fn compact_using<'a, L>(&'a self, context: RemoteContextReference<Iri>, loader: &'a L, options: Options<Iri>) -> CompactResult<L::Error>
    where
        (): VocabularyMut<Iri = Iri>,
        Iri: Clone + Eq + Hash,
        L: Loader,
    {
        self.compact_with_using(vocabulary::no_vocabulary_mut(), context, loader, options).await
    }

    /// Compact the document relative to `context` with the given `loader`.
    ///
    /// Default options are used.
    /// Warnings are reported as `tracing` events.
    /// On success, the result is a [`jstrict::Value`].
    ///
    /// # Example
    ///
    /// ```
    /// use iri_rs::{iri, IriBuf};
    /// use jsonld::{JsonLdProcessor, Options, RemoteDocumentReference, RemoteContextReference, warning};
    ///
    /// # #[tokio::main]
    /// # async fn main() {
    /// let iri = IriBuf::from(iri!("https://example.com/sample.jsonld"));
    /// let input = RemoteDocumentReference::iri(iri);
    ///
    /// let context_iri = IriBuf::from(iri!("https://example.com/context.jsonld"));
    /// let context = RemoteContextReference::iri(context_iri);
    ///
    /// // Use `FsLoader` to redirect any URL starting with `https://example.com/` to
    /// // the local `example` directory. No HTTP query.
    /// let mut loader = jsonld::FsLoader::default();
    /// loader.mount(IriBuf::from(iri!("https://example.com/")), "examples");
    ///
    /// let compact = input
    ///   .compact(
    ///     context,
    ///     &loader
    ///   )
    ///   .await
    ///   .expect("compaction failed");
    /// # }
    /// ```
    async fn compact<'a, L>(&'a self, context: RemoteContextReference<Iri>, loader: &'a L) -> CompactResult<L::Error>
    where
        (): VocabularyMut<Iri = Iri>,
        Iri: Clone + Eq + Hash,
        L: Loader,
    {
        self.compact_with(vocabulary::no_vocabulary_mut(), context, loader).await
    }

    /// Flatten the document with the given `vocabulary`, `generator`
    /// and `loader`, using the given `options` and warning handler.
    ///
    /// An optional `context` can be given to compact the document.
    ///
    /// Flattening requires assigning an identifier to nested anonymous nodes,
    /// which is why the flattening functions take an [`rdfx::Generator`]
    /// as parameter. This generator is in charge of creating new fresh identifiers
    /// (with their metadata). The most common generator is
    /// [`rdfx::generator::Blank`] that creates blank node identifiers.
    ///
    /// On success, the result is a
    /// [`FlattenedDocument`](crate::FlattenedDocument), which is a list of
    /// indexed nodes.
    ///
    /// # Example
    ///
    /// ```
    /// use iri_rs::{iri, IriBuf};
    /// use jsonld::{JsonLdProcessor, Options, RemoteDocumentReference, warning};
    /// use rdfx::vocabulary::{IriVocabularyMut, IndexVocabulary};
    ///
    /// # #[tokio::main]
    /// # async fn main() {
    /// // Creates the vocabulary that will map each `rdfx::vocabulary::Index`
    /// // to an actual `IriBuf`.
    /// let mut vocabulary: IndexVocabulary = IndexVocabulary::new();
    ///
    /// let iri_index = vocabulary.insert(iri!("https://example.com/sample.jsonld"));
    /// let input = RemoteDocumentReference::iri(iri_index);
    ///
    /// // Use `FsLoader` to redirect any URL starting with `https://example.com/` to
    /// // the local `example` directory. No HTTP query.
    /// let mut loader = jsonld::FsLoader::default();
    /// loader.mount(IriBuf::from(iri!("https://example.com/")), "examples");
    ///
    /// let mut generator = rdfx::generator::Blank::new();
    ///
    /// let nodes = input
    ///   .flatten_full(
    ///     &mut vocabulary,
    ///     &mut generator,
    ///     None,
    ///     &loader,
    ///     Options::default(),
    ///     warning::TracingWith
    ///   )
    ///   .await
    ///   .expect("flattening failed");
    /// # }
    /// ```
    async fn flatten_full<'a, N, L>(
        &'a self,
        vocabulary: &'a mut N,
        generator: &'a mut impl LocalGenerator,
        context: Option<RemoteContextReference<Iri>>,
        loader: &'a L,
        options: Options<Iri>,
        warnings: impl 'a + context_processing::WarningHandler<N> + expansion::WarningHandler<N>,
    ) -> FlattenResult<Iri, N::BlankId, L::Error>
    where
        N: VocabularyMut<Iri = Iri>,
        Iri: Clone + Eq + Hash,
        L: Loader,
        N::BlankId: 'a + Clone + Eq + Hash;

    /// Flatten the document with the given `vocabulary`, `generator`
    /// and `loader`, using the given `options`.
    ///
    /// Flattening requires assigning an identifier to nested anonymous nodes,
    /// which is why the flattening functions take an [`rdfx::Generator`]
    /// as parameter. This generator is in charge of creating new fresh identifiers
    /// (with their metadata). The most common generator is
    /// [`rdfx::generator::Blank`] that creates blank node identifiers.
    ///
    /// Warnings are reported as `tracing` events.
    /// On success, the result is a
    /// [`FlattenedDocument`](crate::FlattenedDocument), which is a list of
    /// indexed nodes.
    ///
    /// # Example
    ///
    /// ```
    /// use iri_rs::{iri, IriBuf};
    /// use jsonld::{JsonLdProcessor, Options, RemoteDocumentReference, warning};
    /// use rdfx::vocabulary::{IriVocabularyMut, IndexVocabulary};
    ///
    /// # #[tokio::main]
    /// # async fn main() {
    /// // Creates the vocabulary that will map each `rdfx::vocabulary::Index`
    /// // to an actual `IriBuf`.
    /// let mut vocabulary: IndexVocabulary = IndexVocabulary::new();
    ///
    /// let iri_index = vocabulary.insert(iri!("https://example.com/sample.jsonld"));
    /// let input = RemoteDocumentReference::iri(iri_index);
    ///
    /// // Use `FsLoader` to redirect any URL starting with `https://example.com/` to
    /// // the local `example` directory. No HTTP query.
    /// let mut loader = jsonld::FsLoader::default();
    /// loader.mount(IriBuf::from(iri!("https://example.com/")), "examples");
    ///
    /// let mut generator = rdfx::generator::Blank::new();
    ///
    /// let nodes = input
    ///   .flatten_with_using(
    ///     &mut vocabulary,
    ///     &mut generator,
    ///     &loader,
    ///     Options::default()
    ///   )
    ///   .await
    ///   .expect("flattening failed");
    /// # }
    /// ```
    async fn flatten_with_using<'a, N, L>(
        &'a self,
        vocabulary: &'a mut N,
        generator: &'a mut impl LocalGenerator,
        loader: &'a L,
        options: Options<Iri>,
    ) -> FlattenResult<Iri, N::BlankId, L::Error>
    where
        N: VocabularyMut<Iri = Iri>,
        Iri: Clone + Eq + Hash,
        L: Loader,
        N::BlankId: 'a + Clone + Eq + Hash,
    {
        self.flatten_full(vocabulary, generator, None, loader, options, warning::TracingWith).await
    }

    /// Flatten the document with the given `vocabulary`, `generator`
    /// and `loader`.
    ///
    /// Flattening requires assigning an identifier to nested anonymous nodes,
    /// which is why the flattening functions take an [`rdfx::Generator`]
    /// as parameter. This generator is in charge of creating new fresh identifiers
    /// (with their metadata). The most common generator is
    /// [`rdfx::generator::Blank`] that creates blank node identifiers.
    ///
    /// Default options are used.
    /// Warnings are reported as `tracing` events.
    /// On success, the result is a
    /// [`FlattenedDocument`](crate::FlattenedDocument), which is a list of
    /// indexed nodes.
    ///
    /// # Example
    ///
    /// ```
    /// use iri_rs::{iri, IriBuf};
    /// use jsonld::{JsonLdProcessor, Options, RemoteDocumentReference, warning};
    /// use rdfx::vocabulary::{IriVocabularyMut, IndexVocabulary};
    ///
    /// # #[tokio::main]
    /// # async fn main() {
    /// // Creates the vocabulary that will map each `rdfx::vocabulary::Index`
    /// // to an actual `IriBuf`.
    /// let mut vocabulary: IndexVocabulary = IndexVocabulary::new();
    ///
    /// let iri_index = vocabulary.insert(iri!("https://example.com/sample.jsonld"));
    /// let input = RemoteDocumentReference::iri(iri_index);
    ///
    /// // Use `FsLoader` to redirect any URL starting with `https://example.com/` to
    /// // the local `example` directory. No HTTP query.
    /// let mut loader = jsonld::FsLoader::default();
    /// loader.mount(IriBuf::from(iri!("https://example.com/")), "examples");
    ///
    /// let mut generator = rdfx::generator::Blank::new();
    ///
    /// let nodes = input
    ///   .flatten_with(
    ///     &mut vocabulary,
    ///     &mut generator,
    ///     &loader
    ///   )
    ///   .await
    ///   .expect("flattening failed");
    /// # }
    /// ```
    async fn flatten_with<'a, N, L>(
        &'a self,
        vocabulary: &'a mut N,
        generator: &'a mut impl LocalGenerator,
        loader: &'a L,
    ) -> FlattenResult<Iri, N::BlankId, L::Error>
    where
        N: VocabularyMut<Iri = Iri>,
        Iri: Clone + Eq + Hash,
        L: Loader,
        N::BlankId: 'a + Clone + Eq + Hash,
    {
        self.flatten_with_using(vocabulary, generator, loader, Options::default()).await
    }

    /// Flatten the document with the given `generator`, `loader` and using the
    /// given `options`.
    ///
    /// Flattening requires assigning an identifier to nested anonymous nodes,
    /// which is why the flattening functions take an [`rdfx::Generator`]
    /// as parameter. This generator is in charge of creating new fresh identifiers
    /// (with their metadata). The most common generator is
    /// [`rdfx::generator::Blank`] that creates blank node identifiers.
    ///
    /// Warnings are reported as `tracing` events.
    /// On success, the result is a
    /// [`FlattenedDocument`](crate::FlattenedDocument), which is a list of
    /// indexed nodes.
    ///
    /// # Example
    ///
    /// ```
    /// use iri_rs::{iri, IriBuf};
    /// use jsonld::{JsonLdProcessor, Options, RemoteDocumentReference, warning};
    ///
    /// # #[tokio::main]
    /// # async fn main() {
    /// let iri = IriBuf::from(iri!("https://example.com/sample.jsonld"));
    /// let input = RemoteDocumentReference::iri(iri);
    ///
    /// // Use `FsLoader` to redirect any URL starting with `https://example.com/` to
    /// // the local `example` directory. No HTTP query.
    /// let mut loader = jsonld::FsLoader::default();
    /// loader.mount(IriBuf::from(iri!("https://example.com/")), "examples");
    ///
    /// let mut generator = rdfx::generator::Blank::new();
    ///
    /// let nodes = input
    ///   .flatten_using(
    ///     &mut generator,
    ///     &loader,
    ///     Options::default()
    ///   )
    ///   .await
    ///   .expect("flattening failed");
    /// # }
    /// ```
    async fn flatten_using<'a, L>(
        &'a self,
        generator: &'a mut impl LocalGenerator,
        loader: &'a L,
        options: Options<Iri>,
    ) -> FlattenResult<Iri, BlankIdBuf, L::Error>
    where
        (): VocabularyMut<Iri = Iri>,
        Iri: Clone + Eq + Hash,
        L: Loader,
    {
        self.flatten_with_using(vocabulary::no_vocabulary_mut(), generator, loader, options).await
    }

    /// Flatten the document with the given `generator` and `loader`.
    ///
    /// Flattening requires assigning an identifier to nested anonymous nodes,
    /// which is why the flattening functions take an [`rdfx::Generator`]
    /// as parameter. This generator is in charge of creating new fresh identifiers
    /// (with their metadata). The most common generator is
    /// [`rdfx::generator::Blank`] that creates blank node identifiers.
    ///
    /// Default options are used.
    /// Warnings are reported as `tracing` events.
    /// On success, the result is a
    /// [`FlattenedDocument`](crate::FlattenedDocument), which is a list of
    /// indexed nodes.
    ///
    /// # Example
    ///
    /// ```
    /// use iri_rs::{iri, IriBuf};
    /// use jsonld::{JsonLdProcessor, Options, RemoteDocumentReference, warning};
    ///
    /// # #[tokio::main]
    /// # async fn main() {
    /// let iri = IriBuf::from(iri!("https://example.com/sample.jsonld"));
    /// let input = RemoteDocumentReference::iri(iri);
    ///
    /// // Use `FsLoader` to redirect any URL starting with `https://example.com/` to
    /// // the local `example` directory. No HTTP query.
    /// let mut loader = jsonld::FsLoader::default();
    /// loader.mount(IriBuf::from(iri!("https://example.com/")), "examples");
    ///
    /// let mut generator = rdfx::generator::Blank::new();
    ///
    /// let nodes = input
    ///   .flatten(
    ///     &mut generator,
    ///     &loader
    ///   )
    ///   .await
    ///   .expect("flattening failed");
    /// # }
    /// ```
    async fn flatten<'a, L>(&'a self, generator: &'a mut impl LocalGenerator, loader: &'a L) -> FlattenResult<Iri, BlankIdBuf, L::Error>
    where
        (): VocabularyMut<Iri = Iri>,
        Iri: Clone + Eq + Hash,
        L: Loader,
    {
        self.flatten_with(vocabulary::no_vocabulary_mut(), generator, loader).await
    }

    /// Serializes the document into an RDF dataset with a custom vocabulary
    /// using the given `options` and warnings handler.
    ///
    /// Expands the document and returns a [`ToRdf`] instance from which an
    /// iterator over the RDF quads defined by the document can be accessed
    /// using the [`ToRdf::quads`] method.
    ///
    /// The quads will have type [`rdf::Quads`] which borrows the subject,
    /// predicate and graph values from the documents if possible using [`Cow`].
    /// If you prefer to have quads owning the values directly you can use the
    /// [`ToRdf::cloned_quads`] method or call the [`rdf::Quads::cloned`]
    /// method method form the value returned by [`ToRdf::quads`].
    ///
    /// [`rdf::Quads`]: jsonld_core::rdf::Quads
    /// [`rdf::Quads::cloned`]: jsonld_core::rdf::Quads::cloned
    /// [`Cow`]: std::borrow::Cow
    ///
    /// # Example
    ///
    /// ```
    /// use iri_rs::{iri, IriBuf};
    /// use jsonld::{JsonLdProcessor, Options, RemoteDocumentReference, warning};
    /// use rdfx::{GeneralizedQuad, vocabulary::{IriVocabularyMut, IndexVocabulary}};
    ///
    /// # #[tokio::main]
    /// # async fn main() {
    /// // Creates the vocabulary that will map each `rdfx::vocabulary::Index`
    /// // to an actual `IriBuf`.
    /// let mut vocabulary: IndexVocabulary = IndexVocabulary::new();
    ///
    /// let iri_index = vocabulary.insert(iri!("https://example.com/sample.jsonld"));
    /// let input = RemoteDocumentReference::iri(iri_index);
    ///
    /// // Use `FsLoader` to redirect any URL starting with `https://example.com/` to
    /// // the local `example` directory. No HTTP query.
    /// let mut loader = jsonld::FsLoader::default();
    /// loader.mount(IriBuf::from(iri!("https://example.com/")), "examples");
    ///
    /// let mut generator = rdfx::generator::Blank::new();
    ///
    /// let mut rdf = input
    ///   .to_rdf_full(
    ///     &mut vocabulary,
    ///     &mut generator,
    ///     &loader,
    ///     Options::default(),
    ///     warning::TracingWith
    ///   )
    ///   .await
    ///   .expect("flattening failed");
    ///
    /// for GeneralizedQuad(_s, _p, _o, _g) in rdf.quads() {
    ///   // ...
    /// }
    /// # }
    /// ```
    async fn to_rdf_full<N, G, L>(
        &self,
        mut vocabulary: N,
        generator: G,
        loader: &L,
        options: Options<Iri>,
        warnings: impl context_processing::WarningHandler<N> + expansion::WarningHandler<N>,
    ) -> ToRdfResult<N, G, L::Error>
    where
        N: VocabularyMut<Iri = Iri>,
        Iri: Clone + Eq + Hash,
        L: Loader,
        N::BlankId: Clone + Eq + Hash,
        G: LocalGenerator,
    {
        let rdf_direction = options.rdf_direction;
        let produce_generalized_rdf = options.produce_generalized_rdf;
        let expanded_input = self
            .expand_full(&mut vocabulary, loader, options.unordered(), warnings)
            .await
            .map_err(ToRdfError::Expand)?;
        Ok(ToRdf::new(vocabulary, generator, expanded_input, rdf_direction, produce_generalized_rdf))
    }

    /// Serializes the document into an RDF dataset with a custom vocabulary
    /// using the given `options`.
    ///
    /// Expands the document and returns a [`ToRdf`] instance from which an
    /// iterator over the RDF quads defined by the document can be accessed
    /// using the [`ToRdf::quads`] method.
    ///
    /// The quads will have type [`rdf::Quads`] which borrows the subject,
    /// predicate and graph values from the documents if possible using [`Cow`].
    /// If you prefer to have quads owning the values directly you can use the
    /// [`ToRdf::cloned_quads`] method or call the [`rdf::Quads::cloned`]
    /// method method form the value returned by [`ToRdf::quads`].
    ///
    /// [`rdf::Quads`]: jsonld_core::rdf::Quads
    /// [`rdf::Quads::cloned`]: jsonld_core::rdf::Quads::cloned
    /// [`Cow`]: std::borrow::Cow
    ///
    /// # Example
    ///
    /// ```
    /// use iri_rs::{iri, IriBuf};
    /// use jsonld::{JsonLdProcessor, Options, RemoteDocumentReference, warning};
    /// use rdfx::{GeneralizedQuad, vocabulary::{IriVocabularyMut, IndexVocabulary}};
    ///
    /// # #[tokio::main]
    /// # async fn main() {
    /// // Creates the vocabulary that will map each `rdfx::vocabulary::Index`
    /// // to an actual `IriBuf`.
    /// let mut vocabulary: IndexVocabulary = IndexVocabulary::new();
    ///
    /// let iri_index = vocabulary.insert(iri!("https://example.com/sample.jsonld"));
    /// let input = RemoteDocumentReference::iri(iri_index);
    ///
    /// // Use `FsLoader` to redirect any URL starting with `https://example.com/` to
    /// // the local `example` directory. No HTTP query.
    /// let mut loader = jsonld::FsLoader::default();
    /// loader.mount(IriBuf::from(iri!("https://example.com/")), "examples");
    ///
    /// let mut generator = rdfx::generator::Blank::new();
    ///
    /// let mut rdf = input
    ///   .to_rdf_with_using(
    ///     &mut vocabulary,
    ///     &mut generator,
    ///     &loader,
    ///     Options::default()
    ///   )
    ///   .await
    ///   .expect("flattening failed");
    ///
    /// for GeneralizedQuad(_s, _p, _o, _g) in rdf.quads() {
    ///   // ...
    /// }
    /// # }
    /// ```
    async fn to_rdf_with_using<N, G, L>(&self, vocabulary: N, generator: G, loader: &L, options: Options<Iri>) -> ToRdfResult<N, G, L::Error>
    where
        N: VocabularyMut<Iri = Iri>,
        Iri: Clone + Eq + Hash,
        L: Loader,
        N::BlankId: Clone + Eq + Hash,
        G: LocalGenerator,
    {
        self.to_rdf_full(vocabulary, generator, loader, options, warning::TracingWith).await
    }

    /// Serializes the document into an RDF dataset with a custom vocabulary.
    ///
    /// Default options are used.
    ///
    /// Expands the document and returns a [`ToRdf`] instance from which an
    /// iterator over the RDF quads defined by the document can be accessed
    /// using the [`ToRdf::quads`] method.
    ///
    /// The quads will have type [`rdf::Quads`] which borrows the subject,
    /// predicate and graph values from the documents if possible using [`Cow`].
    /// If you prefer to have quads owning the values directly you can use the
    /// [`ToRdf::cloned_quads`] method or call the [`rdf::Quads::cloned`]
    /// method method form the value returned by [`ToRdf::quads`].
    ///
    /// [`rdf::Quads`]: jsonld_core::rdf::Quads
    /// [`rdf::Quads::cloned`]: jsonld_core::rdf::Quads::cloned
    /// [`Cow`]: std::borrow::Cow
    ///
    /// # Example
    ///
    /// ```
    /// use iri_rs::{iri, IriBuf};
    /// use jsonld::{JsonLdProcessor, Options, RemoteDocumentReference, warning};
    /// use rdfx::{GeneralizedQuad, vocabulary::{IriVocabularyMut, IndexVocabulary}};
    ///
    /// # #[tokio::main]
    /// # async fn main() {
    /// // Creates the vocabulary that will map each `rdfx::vocabulary::Index`
    /// // to an actual `IriBuf`.
    /// let mut vocabulary: IndexVocabulary = IndexVocabulary::new();
    ///
    /// let iri_index = vocabulary.insert(iri!("https://example.com/sample.jsonld"));
    /// let input = RemoteDocumentReference::iri(iri_index);
    ///
    /// // Use `FsLoader` to redirect any URL starting with `https://example.com/` to
    /// // the local `example` directory. No HTTP query.
    /// let mut loader = jsonld::FsLoader::default();
    /// loader.mount(IriBuf::from(iri!("https://example.com/")), "examples");
    ///
    /// let mut generator = rdfx::generator::Blank::new();
    ///
    /// let mut rdf = input
    ///   .to_rdf_with(
    ///     &mut vocabulary,
    ///     &mut generator,
    ///     &loader
    ///   )
    ///   .await
    ///   .expect("flattening failed");
    ///
    /// for GeneralizedQuad(_s, _p, _o, _g) in rdf.quads() {
    ///   // ...
    /// }
    /// # }
    /// ```
    async fn to_rdf_with<N, G, L>(&self, vocabulary: N, generator: G, loader: &L) -> ToRdfResult<N, G, L::Error>
    where
        N: VocabularyMut<Iri = Iri>,
        Iri: Clone + Eq + Hash,
        L: Loader,
        N::BlankId: Clone + Eq + Hash,
        G: LocalGenerator,
    {
        self.to_rdf_full(vocabulary, generator, loader, Options::default(), warning::TracingWith).await
    }

    /// Serializes the document into an RDF dataset using the given `options`.
    ///
    /// Expands the document and returns a [`ToRdf`] instance from which an
    /// iterator over the RDF quads defined by the document can be accessed
    /// using the [`ToRdf::quads`] method.
    ///
    /// The quads will have type [`rdf::Quads`] which borrows the subject,
    /// predicate and graph values from the documents if possible using [`Cow`].
    /// If you prefer to have quads owning the values directly you can use the
    /// [`ToRdf::cloned_quads`] method or call the [`rdf::Quads::cloned`]
    /// method method form the value returned by [`ToRdf::quads`].
    ///
    /// [`rdf::Quads`]: jsonld_core::rdf::Quads
    /// [`rdf::Quads::cloned`]: jsonld_core::rdf::Quads::cloned
    /// [`Cow`]: std::borrow::Cow
    ///
    /// # Example
    ///
    /// ```
    /// use iri_rs::{iri, IriBuf};
    /// use jsonld::{JsonLdProcessor, Options, RemoteDocumentReference, warning};
    /// use rdfx::GeneralizedQuad;
    ///
    /// # #[tokio::main]
    /// # async fn main() {
    /// let iri_index = IriBuf::from(iri!("https://example.com/sample.jsonld"));
    /// let input = RemoteDocumentReference::iri(iri_index);
    ///
    /// // Use `FsLoader` to redirect any URL starting with `https://example.com/` to
    /// // the local `example` directory. No HTTP query.
    /// let mut loader = jsonld::FsLoader::default();
    /// loader.mount(IriBuf::from(iri!("https://example.com/")), "examples");
    ///
    /// let mut generator = rdfx::generator::Blank::new();
    ///
    /// let mut rdf = input
    ///   .to_rdf_using(
    ///     &mut generator,
    ///     &loader,
    ///     Options::default()
    ///   )
    ///   .await
    ///   .expect("flattening failed");
    ///
    /// for GeneralizedQuad(s, p, o, g) in rdf.quads() {
    ///   println!("subject: {}", s);
    ///   println!("predicate: {}", p);
    ///   println!("object: {:?}", o);
    ///
    ///   if let Some(g) = g {
    ///     println!("graph: {}", g);
    ///   }
    /// }
    /// # }
    /// ```
    async fn to_rdf_using<G, L>(&self, generator: G, loader: &L, options: Options<Iri>) -> ToRdfResult<(), G, L::Error>
    where
        (): VocabularyMut<Iri = Iri>,
        Iri: Clone + Eq + Hash,
        L: Loader,
        G: LocalGenerator,
    {
        self.to_rdf_with_using((), generator, loader, options).await
    }

    /// Serializes the document into an RDF dataset.
    ///
    /// Default options are used.
    ///
    /// Expands the document and returns a [`ToRdf`] instance from which an
    /// iterator over the RDF quads defined by the document can be accessed
    /// using the [`ToRdf::quads`] method.
    ///
    /// The quads will have type [`rdf::Quads`] which borrows the subject,
    /// predicate and graph values from the documents if possible using [`Cow`].
    /// If you prefer to have quads owning the values directly you can use the
    /// [`ToRdf::cloned_quads`] method or call the [`rdf::Quads::cloned`]
    /// method method form the value returned by [`ToRdf::quads`].
    ///
    /// [`rdf::Quads`]: jsonld_core::rdf::Quads
    /// [`rdf::Quads::cloned`]: jsonld_core::rdf::Quads::cloned
    /// [`Cow`]: std::borrow::Cow
    ///
    /// # Example
    ///
    /// ```
    /// use iri_rs::{iri, IriBuf};
    /// use jsonld::{JsonLdProcessor, Options, RemoteDocumentReference, warning};
    /// use rdfx::GeneralizedQuad;
    ///
    /// # #[tokio::main]
    /// # async fn main() {
    /// let iri_index = IriBuf::from(iri!("https://example.com/sample.jsonld"));
    /// let input = RemoteDocumentReference::iri(iri_index);
    ///
    /// // Use `FsLoader` to redirect any URL starting with `https://example.com/` to
    /// // the local `example` directory. No HTTP query.
    /// let mut loader = jsonld::FsLoader::default();
    /// loader.mount(IriBuf::from(iri!("https://example.com/")), "examples");
    ///
    /// let mut generator = rdfx::generator::Blank::new();
    ///
    /// let mut rdf = input
    ///   .to_rdf(
    ///     &mut generator,
    ///     &loader
    ///   )
    ///   .await
    ///   .expect("flattening failed");
    ///
    /// for GeneralizedQuad(s, p, o, g) in rdf.quads() {
    ///   println!("subject: {}", s);
    ///   println!("predicate: {}", p);
    ///   println!("object: {:?}", o);
    ///
    ///   if let Some(g) = g {
    ///     println!("graph: {}", g);
    ///   }
    /// }
    /// # }
    /// ```
    async fn to_rdf<G, L>(&self, generator: G, loader: &L) -> ToRdfResult<(), G, L::Error>
    where
        (): VocabularyMut<Iri = Iri>,
        Iri: Clone + Eq + Hash,
        L: Loader,
        G: LocalGenerator,
    {
        self.to_rdf_using(generator, loader, Options::default()).await
    }
}

/// Expanded document paired with the vocabulary and generator used to turn
/// it into RDF quads.
pub struct ToRdf<V: Vocabulary, G> {
    vocabulary: V,
    generator: G,
    doc: ExpandedDocument<V::Iri, V::BlankId>,
    rdf_direction: Option<RdfDirection>,
    produce_generalized_rdf: bool,
}

impl<V: Vocabulary, G: rdfx::LocalGenerator> ToRdf<V, G> {
    fn new(
        mut vocabulary: V,
        mut generator: G,
        mut doc: ExpandedDocument<V::Iri, V::BlankId>,
        rdf_direction: Option<RdfDirection>,
        produce_generalized_rdf: bool,
    ) -> Self
    where
        V: VocabularyMut,
        V::Iri: Clone + Eq + Hash,
        V::BlankId: Clone + Eq + Hash,
    {
        // SAFETY: stock generators only emit blank ids or IRIs.
        let _ = doc.relabel_and_canonicalize_with(&mut vocabulary, &mut generator);
        Self {
            vocabulary,
            generator,
            doc,
            rdf_direction,
            produce_generalized_rdf,
        }
    }

    /// Returns an iterator over the RDF quads of the document, borrowing their
    /// terms.
    pub fn quads(&mut self) -> jsonld_core::rdf::Quads<'_, V, G> {
        self.doc
            .rdf_quads_full(&mut self.vocabulary, &mut self.generator, self.rdf_direction, self.produce_generalized_rdf)
    }

    #[inline(always)]
    /// Returns an iterator over the RDF quads of the document, cloning their
    /// terms.
    pub fn cloned_quads(&mut self) -> jsonld_core::rdf::ClonedQuads<'_, V, G> {
        self.quads().cloned()
    }

    /// Returns the vocabulary the document's identifiers are interned in.
    pub fn vocabulary(&self) -> &V {
        &self.vocabulary
    }

    /// Mutably borrows the vocabulary.
    pub fn vocabulary_mut(&mut self) -> &mut V {
        &mut self.vocabulary
    }

    /// Consumes this value, returning the vocabulary.
    pub fn into_vocabulary(self) -> V {
        self.vocabulary
    }

    /// Returns the generator used to mint blank node identifiers.
    pub fn generator(&self) -> &G {
        &self.generator
    }

    /// Mutably borrows the blank node generator.
    pub fn generator_mut(&mut self) -> &mut G {
        &mut self.generator
    }

    /// Consumes this value, returning the blank node generator.
    pub fn into_generator(self) -> G {
        self.generator
    }

    /// Returns the expanded document being converted to RDF.
    pub fn document(&self) -> &ExpandedDocument<V::Iri, V::BlankId> {
        &self.doc
    }

    /// Mutably borrows the expanded document.
    pub fn document_mut(&mut self) -> &mut ExpandedDocument<V::Iri, V::BlankId> {
        &mut self.doc
    }

    /// Consumes this value, returning the expanded document.
    pub fn into_document(self) -> ExpandedDocument<V::Iri, V::BlankId> {
        self.doc
    }
}

async fn compact_expanded_full<'a, T, N, L>(
    expanded_input: &'a T,
    url: Option<&'a N::Iri>,
    vocabulary: &'a mut N,
    context: RemoteContextReference<N::Iri>,
    loader: &'a L,
    options: Options<N::Iri>,
    mut warnings: impl context_processing::WarningHandler<N>,
) -> Result<jstrict::Value, CompactError<L::Error>>
where
    N: VocabularyMut,
    N::Iri: Clone + Eq + Hash,
    N::BlankId: 'a + Clone + Eq + Hash,
    T: Compact<N::Iri, N::BlankId>,
    L: Loader,
{
    // The context is provided locally, even when it is named by URL: the
    // compacted document embeds its content as its `@context`, as the JSON-LD
    // test suite presumes, and does not reference it. So the content is
    // processed as that embedded `@context` will be read back, against the
    // context base, and its `@base` applies.
    let context_base = url.or(options.base.as_ref());

    let context = context
        .load_context_with(vocabulary, loader)
        .await
        .map_err(|error| CompactError::ContextProcessing(error.into()))?
        .into_document();

    let mut active_context = context
        .process_full(
            vocabulary,
            &Context::new(None),
            loader,
            context_base.cloned(),
            options.context_processing_options(),
            &mut warnings,
        )
        .await
        .map_err(CompactError::ContextProcessing)?;

    match options.base.as_ref() {
        Some(base) => active_context.set_base_iri(Some(base.clone())),
        None => {
            if options.compact_to_relative && active_context.base_iri().is_none() {
                active_context.set_base_iri(url.cloned());
            }
        }
    }

    expanded_input
        .compact_full(vocabulary, active_context.as_ref(), loader, options.compaction_options(), warnings)
        .await
        .map_err(CompactError::Compaction)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use jsonld_core::{NoLoader, RemoteDocument, RemoteDocumentReference};
    use jstrict::Value;
    use rdfx::generator;
    use std::future::Future;

    use super::{CompactError, ExpandError, FlattenError, JsonLdError, Options, ToRdfError};
    use crate::{IriBuf, JsonLdProcessor, context_processing, syntax::ErrorCode};

    /// A URL `NoLoader` refuses, as it refuses every one.
    fn unreachable_url() -> IriBuf {
        IriBuf::new("https://example.com/unreachable.jsonld".to_owned()).unwrap()
    }

    /// An input document that cannot be loaded fails each operation as the
    /// expansion that loads it, and the umbrella error holds every one of
    /// those failures as the same [`JsonLdError::Loading`].
    #[tokio::test]
    async fn an_input_that_cannot_be_loaded_fails_as_its_expansion() {
        let input = RemoteDocumentReference::iri(unreachable_url());
        let context = RemoteDocumentReference::iri(unreachable_url());

        let expanded = input.expand(&NoLoader).await.unwrap_err();
        assert!(matches!(expanded, ExpandError::Loading(_)));
        let compacted = input.compact(context, &NoLoader).await.unwrap_err();
        assert!(matches!(compacted, CompactError::Expand(ExpandError::Loading(_))));
        let flattened = input.flatten(&mut generator::Blank::new(), &NoLoader).await.unwrap_err();
        assert!(matches!(flattened, FlattenError::Expand(ExpandError::Loading(_))));
        let rdf = input.to_rdf(generator::Blank::new(), &NoLoader).await.err().unwrap();
        assert!(matches!(rdf, ToRdfError::Expand(ExpandError::Loading(_))));

        let errors = [
            JsonLdError::from(expanded),
            JsonLdError::from(compacted),
            JsonLdError::from(flattened),
            JsonLdError::from(rdf),
        ];
        for error in errors {
            assert!(matches!(error, JsonLdError::Loading(_)));
            assert_eq!(error.code(), ErrorCode::LoadingDocumentFailed);
        }
    }

    /// A context given to the processor that cannot be loaded fails its
    /// processing, as a remote `@context` of the document does, under the
    /// code of a remote context: the `expandContext` option, and the context
    /// to compact with.
    #[tokio::test]
    async fn a_given_context_that_cannot_be_loaded_fails_its_processing() {
        let document = RemoteDocument::new(None, None, Value::Object(jstrict::Object::default()));

        let options = Options::default().with_expand_context(RemoteDocumentReference::iri(unreachable_url()));
        let error = document.expand_using(&NoLoader, options).await.unwrap_err();
        assert!(matches!(
            error,
            ExpandError::ContextProcessing(context_processing::Error::ContextLoadingFailed(_))
        ));
        assert_eq!(error.code(), ErrorCode::LoadingRemoteContextFailed);

        let error = document.compact(RemoteDocumentReference::iri(unreachable_url()), &NoLoader).await.unwrap_err();
        assert!(matches!(
            error,
            CompactError::ContextProcessing(context_processing::Error::ContextLoadingFailed(_))
        ));
        assert_eq!(error.code(), ErrorCode::LoadingRemoteContextFailed);
    }

    async fn assert_send<F: Future + Send>(f: F) -> F::Output {
        f.await
    }

    #[tokio::test]
    async fn to_rdf_is_send() {
        let generator = generator::Blank::new();
        let document = RemoteDocument::new(None, None, Value::Null);
        let f = document.to_rdf(generator, &NoLoader);
        let _ = assert_send(f).await;
    }
}
