//! Displaying an error with every cause behind it.

use std::{error::Error, fmt};

/// Displays an error followed by each error of its [`source`] chain, joined
/// by `: `.
///
/// The errors of the `jsonld` crates describe their own layer only and expose
/// their cause as their source, so the error alone would not say why it
/// happened: `invalid context`, where the chain reads `invalid context:
/// invalid entry `@propagate`: unexpected string, expected boolean`.
///
/// [`source`]: std::error::Error::source
#[derive(Clone, Copy)]
pub struct ErrorChain<'a>(pub &'a (dyn Error + 'a));

impl fmt::Display for ErrorChain<'_> {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}", self.0)?;
        let mut cause = self.0.source();
        while let Some(error) = cause {
            write!(f, ": {error}")?;
            cause = error.source();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::ErrorChain;

    #[derive(Debug, thiserror::Error)]
    #[error("outer")]
    struct Outer(#[source] Inner);

    #[derive(Debug, thiserror::Error)]
    #[error("inner")]
    struct Inner;

    #[test]
    fn an_error_is_displayed_with_its_causes() {
        assert_eq!(ErrorChain(&Outer(Inner)).to_string(), "outer: inner");
        assert_eq!(ErrorChain(&Inner).to_string(), "inner");
    }
}
