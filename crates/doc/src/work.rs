//! A step counter for linear-time tests across crates. It records paragraph object-lookup
//! character walks, block and path walks, and page items inspected by layout's object lookups,
//! including non-objects and misses. Engine tests measure connector rerouting with this counter.
//! Enabled in this crate's tests and by the test-support feature for callers' tests. In the app
//! the count is nothing.

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    /// The steps counted on this thread.
    static STEPS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// Definitions visited while indexing or looking up styles.
    static STYLE_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// The paragraphs inspected by text box anchor lookups on this thread.
    static TEXT_BOX_ANCHOR_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(any(test, feature = "test-support"))]
pub(crate) fn text_box_anchor_visit() {
    TEXT_BOX_ANCHOR_VISITS.with(|steps| steps.set(steps.get().saturating_add(1)));
}

/// The number of paragraphs inspected by text box anchor lookups during the action.
#[cfg(any(test, feature = "test-support"))]
pub fn count_text_box_anchor_visits(f: impl FnOnce()) -> usize {
    let before = TEXT_BOX_ANCHOR_VISITS.with(std::cell::Cell::get);
    f();
    TEXT_BOX_ANCHOR_VISITS.with(std::cell::Cell::get).saturating_sub(before)
}

/// Count steps in a walk. Shared by document traversal and callers that measure related work.
#[inline(always)]
pub fn steps(n: usize) {
    #[cfg(any(test, feature = "test-support"))]
    STEPS.with(|s| s.set(s.get().saturating_add(n as u64)));
    #[cfg(not(any(test, feature = "test-support")))]
    let _ = n;
}

/// The steps `f` takes.
#[cfg(any(test, feature = "test-support"))]
pub fn count(f: impl FnOnce()) -> u64 {
    let before = STEPS.with(std::cell::Cell::get);
    f();
    STEPS.with(std::cell::Cell::get).saturating_sub(before)
}

/// Count style work separately so other document walks cannot mask repeated scans.
#[inline]
pub(crate) fn style_visits(n: usize) {
    #[cfg(any(test, feature = "test-support"))]
    STYLE_VISITS.with(|steps| steps.set(steps.get().saturating_add(n)));
    #[cfg(not(any(test, feature = "test-support")))]
    let _ = n;
}

/// Definitions indexed or inspected by lookups during the action.
#[cfg(any(test, feature = "test-support"))]
pub fn count_style_visits(f: impl FnOnce()) -> usize {
    let before = STYLE_VISITS.with(std::cell::Cell::get);
    f();
    STYLE_VISITS.with(std::cell::Cell::get).saturating_sub(before)
}
