use crate::LoadError;
use iri_rs::{Iri, IriBuf};
use jsonld_syntax::ErrorCode;

use super::{Loader, RemoteDocument};

/// * [`ChainLoader`]: loads document from the first loader, otherwise falls back to the second one.
///
/// This can be useful for combining, for example,
/// an [`FsLoader`](super::FsLoader) for loading some contexts from a local cache,
/// and a [`ReqwestLoader`](super::ReqwestLoader) for loading any other context from the web.
///
/// Note that it is also possible to nest several [`ChainLoader`]s,
/// to combine more than two loaders.
#[derive(Debug, Clone)]
pub struct ChainLoader<L1, L2>(L1, L2);

impl<L1, L2> ChainLoader<L1, L2> {
    /// Build a new chain loader
    pub fn new(l1: L1, l2: L2) -> Self {
        ChainLoader(l1, l2)
    }
}

impl<L1, L2> Loader for ChainLoader<L1, L2>
where
    L1: Loader,
    L2: Loader,
{
    type Error = ChainError<L1::Error, L2::Error>;

    #[expect(
        clippy::disallowed_methods,
        reason = "a loader delegating to the loader it wraps already runs inside its caller's guarded poll"
    )]
    async fn load(&self, url: Iri<&str>) -> Result<RemoteDocument<IriBuf>, LoadError<Self::Error>> {
        match self.0.load(url).await {
            Ok(doc) => Ok(doc),
            Err(first) => match self.1.load(url).await {
                Ok(doc) => Ok(doc),
                Err(second) => {
                    // The chain fails as the second loader did, unless only the
                    // first one named a code more precise than the default.
                    let code = match second.code() {
                        ErrorCode::LoadingDocumentFailed => first.code(),
                        code => code,
                    };
                    Err(LoadError::new(second.target, ChainError::Both(first.source, second.source)).with_code(code))
                }
            },
        }
    }
}

/// Combined error from two chained loaders.
///
/// The second loader is only consulted after the first has failed, so a
/// chain failure always carries both errors.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ChainError<A, B> {
    /// Both loaders failed: the first with the first error, then the second
    /// with the second.
    ///
    /// An error has a single [`source`](std::error::Error::source), so the
    /// second failure, the one that ended the chain, is the source, and the
    /// message names the first one, which would otherwise be lost to a
    /// reporter walking the source chain.
    #[error("both loaders failed, the first with: {0}")]
    Both(A, #[source] B),
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::NoLoader;
    use iri_rs::iri;

    /// A loader that refuses every document with `multiple context link
    /// headers`, as an HTTP loader does for an ambiguous `Link` header.
    struct Ambiguous;

    impl Loader for Ambiguous {
        type Error = crate::loader::none::CannotLoad;

        async fn load(&self, url: Iri<&str>) -> Result<RemoteDocument<IriBuf>, LoadError<Self::Error>> {
            Err(LoadError::new(url.into(), crate::loader::none::CannotLoad).with_code(ErrorCode::MultipleContextLinkHeaders))
        }
    }

    /// A chain that fails reports the code a loader named, whichever loader
    /// named it, over the default `loading document failed`.
    #[tokio::test]
    #[expect(clippy::disallowed_methods, reason = "the test calls the loaders directly, outside of any algorithm")]
    async fn a_failed_chain_keeps_the_code_a_loader_named() {
        let url = iri!("https://example.com/document.jsonld");

        let error = ChainLoader::new(NoLoader, Ambiguous).load(url).await.unwrap_err();
        assert_eq!(error.code(), ErrorCode::MultipleContextLinkHeaders);

        let error = ChainLoader::new(Ambiguous, NoLoader).load(url).await.unwrap_err();
        assert_eq!(error.code(), ErrorCode::MultipleContextLinkHeaders);

        let error = ChainLoader::new(NoLoader, NoLoader).load(url).await.unwrap_err();
        assert_eq!(error.code(), ErrorCode::LoadingDocumentFailed);
    }
}
