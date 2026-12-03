use contextual::{DisplayWithContext, WithContext};

/// Warning handler.
///
/// This trait is implemented by the unit type `()` which ignores warnings.
/// You can use [`Tracing`] or [`TracingWith`] to report warnings as
/// [`tracing`] events, [`WarningBuf`] to collect them, or implement your own
/// handler.
pub trait Handler<N, W> {
    /// Handle a warning with the given `vocabulary`.
    fn handle(&mut self, vocabulary: &N, warning: W);
}

impl<N, W> Handler<N, W> for () {
    fn handle(&mut self, _vocabulary: &N, _warning: W) {}
}

impl<N, W, H: Handler<N, W>> Handler<N, W> for &mut H {
    fn handle(&mut self, vocabulary: &N, warning: W) {
        H::handle(*self, vocabulary, warning);
    }
}

/// Reports warnings that can be displayed without vocabulary as [`tracing`]
/// events at the `WARN` level.
///
/// Nothing is written anywhere unless the application installs a `tracing`
/// subscriber.
pub struct Tracing;

impl<N, W: std::fmt::Display> Handler<N, W> for Tracing {
    fn handle(&mut self, _vocabulary: &N, warning: W) {
        tracing::warn!("{warning}");
    }
}

/// Reports warnings, displayed with a given vocabulary, as [`tracing`] events
/// at the `WARN` level.
///
/// Nothing is written anywhere unless the application installs a `tracing`
/// subscriber.
pub struct TracingWith;

impl<N, W: DisplayWithContext<N>> Handler<N, W> for TracingWith {
    fn handle(&mut self, vocabulary: &N, warning: W) {
        tracing::warn!("{}", warning.with(vocabulary));
    }
}

/// Warning handler that collects warnings into a [`Vec`] rather than
/// reporting them as they are raised.
///
/// Use it when warnings need to be inspected, filtered or reordered after
/// the algorithm has finished.
pub struct WarningBuf<W>(pub Vec<W>);

impl<W> Default for WarningBuf<W> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<W> WarningBuf<W> {
    /// Creates a new `WarningBuf`.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

impl<N, W> Handler<N, W> for WarningBuf<W> {
    fn handle(&mut self, _vocabulary: &N, warning: W) {
        self.0.push(warning);
    }
}
