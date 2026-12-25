//! Isolated owned local-name payload for `mc:ProcessContent` rules.
//!
//! Kept in a separate crate module (the observation recognizer forbids inline production
//! modules) so `mce.rs` cannot access the inner boxed slice directly and every lookup byte
//! comparison goes through the metered, length-gated accessor.

#[cfg(test)]
use crate::{
    mce::PcPhaseCounters,
    xml::{LONG_KEY_HASH_THRESHOLD, PayloadAllocWork},
};

/// Owned local-name bytes for a `mc:ProcessContent` rule, sealed behind metered
/// length-gated comparison so every byte read during lookup is counted in tests.
pub(crate) struct LocalPayload(Box<[u8]>);

impl LocalPayload {
    /// Allocate and meter an owned local-name payload.
    pub(crate) fn new(bytes: &[u8], #[cfg(test)] phase: &mut PcPhaseCounters, #[cfg(test)] alloc: &mut PayloadAllocWork) -> Self {
        let payload = Self(Box::from(bytes));
        #[cfg(test)]
        {
            phase.local_payload_copies += 1;
            phase.local_payload_copied_bytes += bytes.len();
            alloc.record_alloc(bytes.len());
        }
        payload
    }

    /// Length-gated, metered equality comparison against `other`.
    pub(crate) fn eq_bytes(&self, other: &[u8], #[cfg(test)] phase: &mut PcPhaseCounters) -> bool {
        let Self(bytes) = self;
        if bytes.len() != other.len() {
            return false;
        }
        #[cfg(test)]
        {
            phase.local_eq_calls += 1;
            phase.local_eq_bytes += other.len();
            if other.len() >= LONG_KEY_HASH_THRESHOLD {
                phase.long_local_eq_bytes += other.len();
            }
        }
        bytes.as_ref() == other
    }

    /// Consume and drop the payload, recording the metered release in tests.
    pub(crate) fn release(self, #[cfg(test)] phase: &mut PcPhaseCounters, #[cfg(test)] alloc: &mut PayloadAllocWork) {
        let Self(bytes) = self;
        #[cfg(test)]
        {
            let len = bytes.len();
            phase.local_payload_drops += 1;
            phase.local_payload_dropped_bytes += len;
            alloc.record_drop(len);
        }
        drop(bytes);
    }

    /// Exhaustively destructure `Self` for test retention accounting so adding any extra
    /// payload field fails compilation unless retention accounts for it.
    #[cfg(test)]
    pub(crate) fn retained_payload_bytes(&self) -> usize {
        let Self(bytes) = self;
        bytes.len()
    }
}
