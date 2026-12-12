//! A step counter for linear-time tests across crates. It records paragraph object-lookup
//! character walks, block and path walks, and page items inspected by layout's object lookups,
//! including non-objects and misses. Engine tests measure connector rerouting with this counter.
//! Enabled in this crate's tests and by the test-support feature for callers' tests. In the app
//! the count is nothing.

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    /// The steps counted on this thread.
    static STEPS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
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
