use super::{
    CompactError,
    CompactResult,
    CompareResult,
    ExpandError,
    ExpandResult,
    FlattenError,
    FlattenResult,
    JsonLdProcessor,
    Options,
    compact_expanded_full,
};
use crate::{
    Context,
    Flatten,
    IntoDocumentResult,
    Loader,
    RemoteDocument,
    RemoteDocumentReference,
    context_processing::{self, Process},
    expansion::{self, Expand},
};
use contextual::WithContext;
use jsonld_core::{ContextLoadError, Document, RemoteContext, RemoteContextReference};
use rdfx::{LocalGenerator, vocabulary::VocabularyMut};
use std::hash::Hash;

impl<I> JsonLdProcessor<I> for RemoteDocument<I> {
    async fn compare_full<N, L>(
        &self,
        other: &Self,
        vocabulary: &mut N,
        loader: &L,
        options: Options<I>,
        mut warnings: impl context_processing::WarningHandler<N> + expansion::WarningHandler<N>,
    ) -> CompareResult<L::Error>
    where
        N: VocabularyMut<Iri = I>,
        I: Clone + Eq + Hash,
        N::BlankId: Clone + Eq + Hash,
        L: Loader,
    {
        if jsonld_syntax::Compare::compare(self.document(), other.document()) {
            let a = JsonLdProcessor::expand_full(self, vocabulary, loader, options.clone(), &mut warnings).await?;
            let b = JsonLdProcessor::expand_full(other, vocabulary, loader, options, &mut warnings).await?;
            Ok(a == b)
        } else {
            Ok(false)
        }
    }

    async fn expand_full<N, L>(
        &self,
        vocabulary: &mut N,
        loader: &L,
        mut options: Options<I>,
        mut warnings: impl context_processing::WarningHandler<N> + expansion::WarningHandler<N>,
    ) -> ExpandResult<I, N::BlankId, L::Error>
    where
        N: VocabularyMut<Iri = I>,
        I: Clone + Eq + Hash,
        N::BlankId: Clone + Eq + Hash,
        L: Loader,
    {
        let mut active_context = Context::new(options.base.clone().or_else(|| self.url().cloned()));

        if let Some(expand_context) = options.expand_context.take() {
            // A context that cannot be loaded fails processing, as a remote
            // `@context` the algorithm dereferences itself does.
            let context = load_context(expand_context, vocabulary, loader)
                .await
                .map_err(|error| ExpandError::ContextProcessing(error.into()))?;
            // One held in memory resolves against the original base URL.
            let base_url = active_context.original_base_url().cloned();
            active_context = process_context_document(
                &context,
                vocabulary,
                &active_context,
                loader,
                base_url,
                options.context_processing_options(),
                &mut warnings,
            )
            .await
            .map_err(ExpandError::ContextProcessing)?
            .into_processed();
        }

        if let Some(context_url) = self.context_url() {
            let context = load_context(RemoteDocumentReference::Iri(context_url.clone()), vocabulary, loader)
                .await
                .map_err(|error| ExpandError::ContextProcessing(error.into()))?;
            active_context = process_context_document(
                &context,
                vocabulary,
                &active_context,
                loader,
                None,
                options.context_processing_options(),
                &mut warnings,
            )
            .await
            .map_err(ExpandError::ContextProcessing)?
            .into_processed();
        }

        self.document()
            .expand_full(
                vocabulary,
                active_context,
                // `Options::base` overrides the document's own URL, matching
                // its documentation and the initial-context base above.
                options.base.as_ref().or(self.url()),
                loader,
                options.expansion_options(),
                warnings,
            )
            .await
            .map_err(ExpandError::Expansion)
    }

    async fn into_document_full<'a, N, L>(
        self,
        vocabulary: &'a mut N,
        loader: &'a L,
        options: Options<I>,
        warnings: impl 'a + context_processing::WarningHandler<N> + expansion::WarningHandler<N>,
    ) -> IntoDocumentResult<I, N::BlankId, L::Error>
    where
        N: VocabularyMut<Iri = I>,
        I: 'a + Clone + Eq + Hash,
        N::BlankId: 'a + Clone + Eq + Hash,
        L: Loader,
    {
        let expanded = JsonLdProcessor::expand_full(&self, vocabulary, loader, options, warnings).await?;
        Ok(Document::new(self, expanded))
    }

    async fn compact_full<'a, N, L>(
        &'a self,
        vocabulary: &'a mut N,
        context: RemoteContextReference<I>,
        loader: &'a L,
        options: Options<I>,
        mut warnings: impl 'a + context_processing::WarningHandler<N> + expansion::WarningHandler<N>,
    ) -> CompactResult<L::Error>
    where
        N: VocabularyMut<Iri = I>,
        I: Clone + Eq + Hash,
        N::BlankId: 'a + Clone + Eq + Hash,
        L: Loader,
    {
        let expanded_input = JsonLdProcessor::expand_full(self, vocabulary, loader, options.clone().unordered(), &mut warnings)
            .await
            .map_err(CompactError::Expand)?;

        compact_expanded_full(&expanded_input, self.url(), vocabulary, context, loader, options, warnings).await
    }

    async fn flatten_full<'a, N, L>(
        &'a self,
        vocabulary: &'a mut N,
        generator: &'a mut impl LocalGenerator,
        context: Option<RemoteContextReference<I>>,
        loader: &'a L,
        options: Options<I>,
        mut warnings: impl 'a + context_processing::WarningHandler<N> + expansion::WarningHandler<N>,
    ) -> FlattenResult<I, N::BlankId, L::Error>
    where
        N: VocabularyMut<Iri = I>,
        I: Clone + Eq + Hash,
        N::BlankId: 'a + Clone + Eq + Hash,
        L: Loader,
    {
        let expanded_input = JsonLdProcessor::expand_full(self, vocabulary, loader, options.clone().unordered(), &mut warnings)
            .await
            .map_err(FlattenError::Expand)?;

        let flattened_output = Flatten::flatten_with(expanded_input, vocabulary, generator, options.ordered)?;

        match context {
            Some(context) => compact_expanded_full(&flattened_output, self.url(), vocabulary, context, loader, options, warnings)
                .await
                .map_err(FlattenError::Compact),
            None => Ok(jsonld_syntax::IntoJson::into_json(flattened_output.into_with(vocabulary))),
        }
    }
}

impl<I> JsonLdProcessor<I> for RemoteDocumentReference<I, jstrict::Value> {
    async fn compare_full<N, L>(
        &self,
        other: &Self,
        vocabulary: &mut N,
        loader: &L,
        options: Options<I>,
        warnings: impl context_processing::WarningHandler<N> + expansion::WarningHandler<N>,
    ) -> CompareResult<L::Error>
    where
        N: VocabularyMut<Iri = I>,
        I: Clone + Eq + Hash,
        N::BlankId: Clone + Eq + Hash,
        L: Loader,
    {
        let a = self.loaded_with(vocabulary, loader).await?;
        let b = other.loaded_with(vocabulary, loader).await?;
        JsonLdProcessor::compare_full(a.as_ref(), b.as_ref(), vocabulary, loader, options, warnings).await
    }

    async fn expand_full<N, L>(
        &self,
        vocabulary: &mut N,
        loader: &L,
        options: Options<I>,
        warnings: impl context_processing::WarningHandler<N> + expansion::WarningHandler<N>,
    ) -> ExpandResult<I, N::BlankId, L::Error>
    where
        N: VocabularyMut<Iri = I>,
        I: Clone + Eq + Hash,
        N::BlankId: Clone + Eq + Hash,
        L: Loader,
    {
        let doc = self.loaded_with(vocabulary, loader).await?;
        JsonLdProcessor::expand_full(doc.as_ref(), vocabulary, loader, options, warnings).await
    }

    async fn into_document_full<'a, N, L>(
        self,
        vocabulary: &'a mut N,
        loader: &'a L,
        options: Options<I>,
        warnings: impl 'a + context_processing::WarningHandler<N> + expansion::WarningHandler<N>,
    ) -> IntoDocumentResult<I, N::BlankId, L::Error>
    where
        N: VocabularyMut<Iri = I>,
        I: 'a + Clone + Eq + Hash,
        N::BlankId: 'a + Clone + Eq + Hash,
        L: Loader,
    {
        let doc = self.load_with(vocabulary, loader).await?;
        JsonLdProcessor::into_document_full(doc, vocabulary, loader, options, warnings).await
    }

    async fn compact_full<'a, N, L>(
        &'a self,
        vocabulary: &'a mut N,
        context: RemoteContextReference<I>,
        loader: &'a L,
        options: Options<I>,
        warnings: impl 'a + context_processing::WarningHandler<N> + expansion::WarningHandler<N>,
    ) -> CompactResult<L::Error>
    where
        N: VocabularyMut<Iri = I>,
        I: Clone + Eq + Hash,
        N::BlankId: 'a + Clone + Eq + Hash,
        L: Loader,
    {
        // Loading the input is the first step of expanding it.
        let doc = self.loaded_with(vocabulary, loader).await.map_err(ExpandError::Loading)?;
        JsonLdProcessor::compact_full(doc.as_ref(), vocabulary, context, loader, options, warnings).await
    }

    async fn flatten_full<'a, N, L>(
        &'a self,
        vocabulary: &'a mut N,
        generator: &'a mut impl LocalGenerator,
        context: Option<RemoteContextReference<I>>,
        loader: &'a L,
        options: Options<I>,
        warnings: impl 'a + context_processing::WarningHandler<N> + expansion::WarningHandler<N>,
    ) -> FlattenResult<I, N::BlankId, L::Error>
    where
        N: VocabularyMut<Iri = I>,
        I: Clone + Eq + Hash,
        N::BlankId: 'a + Clone + Eq + Hash,
        L: Loader,
    {
        // Loading the input is the first step of expanding it.
        let doc = self.loaded_with(vocabulary, loader).await.map_err(ExpandError::Loading)?;
        JsonLdProcessor::flatten_full(doc.as_ref(), vocabulary, generator, context, loader, options, warnings).await
    }
}

/// Loads the context `reference` names.
///
/// A context named by URL keeps the URL it was read from: the one the loader
/// reports, else the one it was named by.
async fn load_context<N, L>(
    reference: RemoteContextReference<N::Iri>,
    vocabulary: &mut N,
    loader: &L,
) -> Result<RemoteContext<N::Iri>, ContextLoadError<L::Error>>
where
    N: VocabularyMut,
    N::Iri: Clone + Eq + Hash,
    L: Loader,
{
    let named_url = match &reference {
        RemoteDocumentReference::Iri(url) => Some(url.clone()),
        RemoteDocumentReference::Loaded(_) => None,
    };
    let mut document = reference.load_context_with(vocabulary, loader).await?;
    if document.url().is_none() {
        document.set_url(named_url);
    }
    Ok(document)
}

/// Processes the `@context` of `document` on top of `active_context`.
///
/// A context read from a URL is processed as the remote context it is, as the
/// context processing algorithm processes one it dereferences (JSON-LD 1.1 API
/// section 4.1.2, step 5.2.6): against that URL, and with any `@base` entry in
/// it ignored (step 5.7). One held in memory is processed against `base_url`.
async fn process_context_document<'l, N, L, W>(
    document: &'l RemoteContext<N::Iri>,
    vocabulary: &mut N,
    active_context: &Context<N::Iri, N::BlankId>,
    loader: &L,
    base_url: Option<N::Iri>,
    options: context_processing::Options,
    warnings: W,
) -> Result<context_processing::Processed<'l, N::Iri, N::BlankId>, context_processing::Error<L::Error>>
where
    N: VocabularyMut,
    N::Iri: Clone + Eq + Hash,
    N::BlankId: Clone + PartialEq,
    L: Loader,
    W: context_processing::WarningHandler<N>,
{
    let context = document.document();
    match document.url() {
        Some(url) => {
            context
                .process_remote_full(vocabulary, active_context, loader, url.clone(), options, warnings)
                .await
        }
        None => context.process_full(vocabulary, active_context, loader, base_url, options, warnings).await,
    }
}
