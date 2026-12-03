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
use jsonld_core::{Document, RemoteContextReference};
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
            let context_document = expand_context
                .load_context_with(vocabulary, loader)
                .await
                .map_err(ExpandError::ContextLoading)?;
            // A context read from a URL resolves against the URL it was finally
            // read from (JSON-LD 1.1 API section 4.1.2 step 5.2.6), one held in
            // memory against the original base URL.
            let context_base = context_document.url().or(active_context.original_base_url()).cloned();
            active_context = context_document
                .into_document()
                .process_full(
                    vocabulary,
                    &active_context,
                    loader,
                    context_base,
                    options.context_processing_options(),
                    &mut warnings,
                )
                .await
                .map_err(ExpandError::ContextProcessing)?
                .into_processed();
        }

        if let Some(context_url) = self.context_url() {
            let context_document = RemoteDocumentReference::Iri(context_url.clone())
                .load_context_with(vocabulary, loader)
                .await
                .map_err(ExpandError::ContextLoading)?;
            // The context resolves against the URL it was finally read from
            // (JSON-LD 1.1 API section 4.1.2 step 5.2.6).
            let context_base = context_document.url().unwrap_or(context_url).clone();
            active_context = context_document
                .into_document()
                .process_full(
                    vocabulary,
                    &active_context,
                    loader,
                    Some(context_base),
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
        let doc = self.loaded_with(vocabulary, loader).await?;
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
        let doc = self.loaded_with(vocabulary, loader).await?;
        JsonLdProcessor::flatten_full(doc.as_ref(), vocabulary, generator, context, loader, options, warnings).await
    }
}
