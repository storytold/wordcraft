//! Monotonic candidate budget meter for structural validation checks (G3).
//!
//! Each check declares three limits: candidate count, retained raw bytes, and finding cap.
//! Each is a running total for the whole check (across every candidate charged to the meter, and
//! every rule whose findings are charged to it), not a per-part or per-rule cap. The
//! [`crate::Limits`] fields `facts`/`entries`, `part_bytes`/`total_bytes`, and `findings_per_rule`
//! are only suggested sources for the values; `part_bytes` and `findings_per_rule` are enforced
//! per part and per rule elsewhere, so a check must choose a value that suits its own totals.
//!
//! # Construction boundaries and cost basis
//!
//! [`RawCandidate`] offers exactly two construction paths:
//! - [`RawCandidate::from_attribute`], which borrows a `quick-xml` [`Attribute`]'s
//!   value bytes as supplied, unchanged — callers that need the original spelling
//!   must pass the attribute before XML 1.0 normalization or reference expansion;
//!   and
//! - [`RawCandidate::from_entry`], which reads the package reader's
//!   [`crate::package::Entry`] availability flag (`has_bytes`) and verified
//!   `decompressed_len` as supplied (the streaming package loader does not
//!   retain raw entry byte buffers in memory).
//!
//! No constructor accepts [`crate::xml::AttrValue`], a generic string (`&str`),
//! a generic byte slice (`&[u8]`), or a bare length (`u64`/`usize`), and the
//! charged cost is always the length of the slice or verified decompressed entry
//! length a constructor was given. That is a crate-internal boundary discipline,
//! not a provenance proof: both carrier types can be assembled by other code
//! inside this crate, so a caller could hand a constructor a carrier whose bytes
//! were normalized or whose length was fabricated upstream, and the meter would
//! charge that value as given. Type-level sealing — opaque raw values issued at
//! XML extraction and package loading, with private construction — is future work
//! and is not claimed here.
//!
//! # Call-order monotonicity and adoption requirements
//!
//! [`CandidateBudget`] appends charges strictly in **call order** and offers no reorder, refund,
//! release, decrement, or reset operation. Each [`RawCandidate`] is single-use (neither `Clone`
//! nor `Copy`) and can be charged at most once. Findings can only be charged through the scoped
//! [`Encounter`] handle returned by [`CandidateBudget::charge`].
//!
//! The meter enforces call-order monotonicity, not scanner loop structure. Adopting scanners
//! (such as the `#8984` and `#8869` rebases) **must**:
//! 1. Construct a [`RawCandidate`] and pass it to [`CandidateBudget::charge`] at their iteration
//!    step **before** exposing the candidate to classification, admission, or withholding.
//! 2. Spend a potential finding's slot at encounter through [`Encounter::charge_finding`] whether
//!    the candidate is admitted or withheld — that is what makes withholding neutral under a
//!    binding finding cap.

use quick_xml::events::attributes::Attribute;

enum RawCandidateSource<'a> {
    Attribute(&'a [u8]),
    EntryLen(u64),
}

/// Single-use source for one encountered candidate.
///
/// The only construction paths offered are [`Self::from_attribute`] (borrowing an attribute's
/// raw value slice) and [`Self::from_entry`] (carrying a package entry's verified decompressed
/// byte length when `entry.has_bytes` is true); normalized types such as
/// [`crate::xml::AttrValue`], generic strings (`&str`), generic byte slices (`&[u8]`), and bare
/// lengths are intentionally not accepted. The charged cost is the length supplied by the chosen
/// constructor — see the module docs for the exact scope of that guarantee (crate-internal
/// boundary discipline, not a provenance proof).
///
/// Neither `Clone` nor `Copy` is implemented so a constructed candidate can be consumed and
/// charged at most once.
pub(crate) struct RawCandidate<'a>(RawCandidateSource<'a>);

impl<'a> RawCandidate<'a> {
    /// Construct a candidate borrowing the supplied attribute's value bytes unchanged.
    /// Callers that need the original spelling must pass the attribute before XML 1.0
    /// attribute-value normalization or reference expansion.
    pub(crate) fn from_attribute(attr: &'a Attribute<'_>) -> Self {
        Self(RawCandidateSource::Attribute(attr.value.as_ref()))
    }

    /// Construct a length-carrying candidate from a package reader [`crate::package::Entry`].
    ///
    /// Returns `None` when `!entry.has_bytes` or the verified decompressed length is absent (for
    /// example, a directory, oversized, or unreadable entry); otherwise the returned candidate
    /// carries `entry.decompressed_len()` for a subsequent [`CandidateBudget::charge`], which
    /// debits that length.
    pub(crate) fn from_entry(entry: &'a crate::package::Entry) -> Option<Self> {
        observation_contract! {
            rules: "-";
            collections: "-";
            scope: "availability flag (has_bytes) and verified decompressed byte length of a single package reader Entry for CandidateBudget accounting";
            loss: "entry bytes unavailable (directory, oversized, or unreadable ZIP entry)";
            fallback: "return None when !entry.has_bytes or decompressed_len is absent; never synthesizes bytes or concludes absence";
            package_loss: "independent";
        }

        if !entry.has_bytes {
            return None;
        }
        entry.decompressed_len().map(|len| Self(RawCandidateSource::EntryLen(len)))
    }

    /// Raw byte length charged against the retained-byte limit.
    pub(crate) fn raw_len(self) -> u64 {
        match self.0 {
            RawCandidateSource::Attribute(bytes) => u64::try_from(bytes.len()).unwrap_or(u64::MAX),
            RawCandidateSource::EntryLen(len) => len,
        }
    }
}

/// Scoped handle for a single charged candidate encounter.
///
/// Returned by [`CandidateBudget::charge`], tying every finding charge to an already-charged
/// candidate encounter. While this handle is live, the caller may query budget state and record
/// findings arising from this encounter.
///
/// **Neutrality rule:** a potential finding spends its slot at encounter through
/// [`Self::charge_finding`] whether the candidate is admitted or withheld — that is what makes
/// withholding neutral under a binding finding cap.
pub(crate) struct Encounter<'a> {
    budget: &'a mut CandidateBudget,
}

impl Encounter<'_> {
    /// Charge one finding for this encounter against the finding cap.
    ///
    /// Charging is monotonic and permanent: once spent, a finding slot cannot be refunded, and
    /// exceeding `max_findings` (or overflowing `usize`) latches [`Self::exhausted`] to `true`.
    /// Call this for any potential finding at encounter whether the candidate is admitted or
    /// withheld.
    pub(crate) fn charge_finding(&mut self) {
        match self.budget.charged_findings.checked_add(1) {
            Some(next) => {
                self.budget.charged_findings = next;
                if next > self.budget.max_findings {
                    self.budget.exhausted = true;
                }
            }
            None => {
                self.budget.charged_findings = usize::MAX;
                self.budget.exhausted = true;
            }
        }
    }

    /// Whether any of the budget's three limits has been exceeded.
    pub(crate) fn exhausted(&self) -> bool {
        self.budget.exhausted()
    }

    /// Total candidates charged to the underlying budget so far.
    pub(crate) fn candidates_charged(&self) -> usize {
        self.budget.candidates_charged()
    }

    /// Total raw bytes charged to the underlying budget so far.
    pub(crate) fn bytes_charged(&self) -> u64 {
        self.budget.bytes_charged()
    }

    /// Total findings charged to the underlying budget so far.
    pub(crate) fn findings_charged(&self) -> usize {
        self.budget.findings_charged()
    }
}

/// Monotonic resource meter for a single validation check (G3).
///
/// Tracks the three limits a check declares, each a running total for the whole check:
/// - candidate count (`max_candidates`; `Limits::facts` / `Limits::entries` are suggested sources),
/// - retained raw bytes (`max_retained_bytes`; summed over every charged candidate, so
///   `Limits::part_bytes`, a per-part cap, is not equivalent; `Limits::total_bytes` is a suggested source),
/// - finding cap (`max_findings`; counted across all rules charged to this meter, unlike the
///   per-rule `Limits::findings_per_rule`, which is only a suggested source).
///
/// Structural invariants:
/// - Charges append strictly in **call order** with no reorder, refund, release, decrement, or
///   reset method, and neither `Clone` nor `Copy` is implemented so callers cannot snapshot and
///   roll back a budget.
/// - Each [`RawCandidate`] is single-use and can be charged at most once, on the byte length
///   supplied through [`RawCandidate::from_attribute`] or [`RawCandidate::from_entry`] —
///   the only construction paths offered.
/// - Findings can only be charged through the scoped [`Encounter`] handle returned by
///   [`Self::charge`].
/// - Exhaustion is a latched, queryable state ([`Self::exhausted`]), never an error.
///
/// Adoption requirement (`#8984`/`#8869` rebases): scanners must construct and charge each
/// [`RawCandidate`] at their iteration step before exposing the candidate to classification, and
/// must charge any potential finding through the returned [`Encounter`] handle regardless of
/// whether the candidate is admitted or withheld.
pub(crate) struct CandidateBudget {
    max_candidates: usize,
    max_retained_bytes: u64,
    max_findings: usize,
    charged_candidates: usize,
    charged_bytes: u64,
    charged_findings: usize,
    exhausted: bool,
}

impl CandidateBudget {
    /// Construct a meter from the three limits a check declares: candidate count, retained raw
    /// bytes, and finding cap.
    pub(crate) fn new(max_candidates: usize, max_retained_bytes: u64, max_findings: usize) -> Self {
        Self { max_candidates, max_retained_bytes, max_findings, charged_candidates: 0, charged_bytes: 0, charged_findings: 0, exhausted: false }
    }

    /// Charge one encountered candidate against the candidate-count and retained-byte limits,
    /// returning a scoped [`Encounter`] handle for any findings tied to this encounter.
    ///
    /// Adopting scanners must construct `candidate` and call this method at their iteration step
    /// before exposing the candidate to classification, admission, or withholding. Cost is computed
    /// strictly from [`RawCandidate::raw_len`]. Once any limit is exceeded (or a counter
    /// overflows), [`Self::exhausted`] latches to `true` permanently.
    pub(crate) fn charge(&mut self, candidate: RawCandidate<'_>) -> Encounter<'_> {
        match self.charged_candidates.checked_add(1) {
            Some(next) => {
                self.charged_candidates = next;
                if next > self.max_candidates {
                    self.exhausted = true;
                }
            }
            None => {
                self.charged_candidates = usize::MAX;
                self.exhausted = true;
            }
        }
        let raw_bytes = candidate.raw_len();
        match self.charged_bytes.checked_add(raw_bytes) {
            Some(next) => {
                self.charged_bytes = next;
                if next > self.max_retained_bytes {
                    self.exhausted = true;
                }
            }
            None => {
                self.charged_bytes = u64::MAX;
                self.exhausted = true;
            }
        }
        Encounter { budget: self }
    }

    /// Whether any of the three limits has been exceeded.
    ///
    /// Exhaustion is a latched, queryable state rather than an error: once `true`, no subsequent
    /// operation can clear it.
    pub(crate) fn exhausted(&self) -> bool {
        self.exhausted
    }

    /// Total candidates charged so far (monotonic, non-decreasing).
    pub(crate) fn candidates_charged(&self) -> usize {
        self.charged_candidates
    }

    /// Total raw bytes charged so far (monotonic, non-decreasing).
    pub(crate) fn bytes_charged(&self) -> u64 {
        self.charged_bytes
    }

    /// Total findings charged so far (monotonic, non-decreasing).
    pub(crate) fn findings_charged(&self) -> usize {
        self.charged_findings
    }
}

#[cfg(test)]
mod tests {
    use super::{CandidateBudget, Encounter, RawCandidate};
    use crate::package::Entry;
    use crate::xml::AttrValue;
    use quick_xml::{Reader, events::Event};

    /// Build a package reader `Entry` carrying an optional verified decompressed length for unit tests.
    fn entry_with_bytes(bytes: Option<&[u8]>) -> Entry {
        Entry::with_decompressed_len(bytes.map(|b| b.len() as u64))
    }

    /// Charge a raw byte payload via the `Entry` -> `RawCandidate::from_entry` boundary.
    fn charge_entry<'a>(budget: &'a mut CandidateBudget, bytes: &[u8]) -> Encounter<'a> {
        let entry = entry_with_bytes(Some(bytes));
        budget.charge(RawCandidate::from_entry(&entry).unwrap())
    }

    /// Parse the first start/empty element in `xml` and invoke `f` with its raw `Attribute`s.
    fn with_first_element_attrs(xml: &str, f: impl FnOnce(&[quick_xml::events::attributes::Attribute<'_>])) {
        let mut reader = Reader::from_str(xml);
        let mut buf = Vec::new();
        let found = loop {
            match reader.read_event_into(&mut buf).unwrap() {
                Event::Start(e) | Event::Empty(e) => {
                    let attrs: Vec<_> = e.attributes().collect::<Result<Vec<_>, _>>().unwrap();
                    f(&attrs);
                    break true;
                }
                Event::Eof => break false,
                _ => {}
            }
            buf.clear();
        };
        assert!(found, "expected an XML element in test fixture");
    }

    #[test]
    fn finding_slot_is_spent_only_when_charge_finding_is_called() {
        // The meter has no notion of admission or withholding: a finding slot is spent exactly
        // when `charge_finding` is called on the encounter, and never otherwise. A caller that
        // follows the adoption requirement (charge the potential finding at encounter, whether
        // or not the candidate is later withheld) spends the slot, so the next encounter's
        // finding is the one that crosses the cap. The type cannot force a caller to do so.
        let mut budget = CandidateBudget::new(10, 10, 1);
        let mut first = charge_entry(&mut budget, b"a");
        first.charge_finding();
        assert!(!first.exhausted());
        assert_eq!(first.findings_charged(), 1);
        let mut second = charge_entry(&mut budget, b"b");
        assert!(!second.exhausted());
        second.charge_finding();
        assert!(second.exhausted());
        assert_eq!((budget.candidates_charged(), budget.bytes_charged(), budget.findings_charged()), (2, 2, 2));

        // A caller that skips the finding charge for the first candidate leaves the cap open for
        // the second: the meter only reflects what was charged.
        let mut skipped = CandidateBudget::new(10, 10, 1);
        assert!(!charge_entry(&mut skipped, b"a").exhausted());
        let mut second = charge_entry(&mut skipped, b"b");
        second.charge_finding();
        assert!(!second.exhausted());
        assert_eq!(skipped.findings_charged(), 1);
    }

    #[test]
    fn call_order_determines_which_encounter_observes_exhaustion() {
        // Call order determines which encounter crosses the limit: swapping a large and small
        // candidate changes which call observes exhaustion while totals after both match.
        let mut large_first = CandidateBudget::new(10, 5, 10);
        assert!(charge_entry(&mut large_first, b"123456").exhausted());
        assert!(charge_entry(&mut large_first, b"a").exhausted());

        let mut small_first = CandidateBudget::new(10, 5, 10);
        assert!(!charge_entry(&mut small_first, b"a").exhausted());
        assert!(charge_entry(&mut small_first, b"123456").exhausted());
        assert_eq!(large_first.bytes_charged(), small_first.bytes_charged());
        assert_eq!(large_first.candidates_charged(), small_first.candidates_charged());
        assert_eq!(large_first.findings_charged(), small_first.findings_charged());
    }

    #[test]
    fn charging_matches_independent_model_stepwise_and_latches_overflow() {
        let (max_c, max_b, max_f) = (3usize, 12u64, 2usize);
        let mut budget = CandidateBudget::new(max_c, max_b, max_f);

        // Independent counter model computed solely from limits and the op sequence below.
        let mut model_c: usize = 0;
        let mut model_b: u64 = 0;
        let mut model_f: usize = 0;
        let mut model_exh = false;

        // Each op is (raw_bytes, findings_in_encounter). Includes a zero-byte candidate,
        // an encounter charging multiple findings (crossing the finding cap), and post-exhaustion
        // charges of candidates and findings.
        let ops: &[(&[u8], usize)] = &[(b"", 0), (b"abcd", 1), (b"efghijkl", 2), (b"oversize-trigger", 1), (b"", 0), (b"after-exhaustion", 2)];

        assert_eq!(
            (budget.candidates_charged(), budget.bytes_charged(), budget.findings_charged(), budget.exhausted()),
            (model_c, model_b, model_f, model_exh)
        );

        for &(raw, findings) in ops {
            let mut enc = charge_entry(&mut budget, raw);
            model_c += 1;
            model_b += raw.len() as u64;
            if model_c > max_c || model_b > max_b {
                model_exh = true;
            }
            assert_eq!(
                (enc.candidates_charged(), enc.bytes_charged(), enc.findings_charged(), enc.exhausted()),
                (model_c, model_b, model_f, model_exh)
            );

            for _ in 0..findings {
                enc.charge_finding();
                model_f += 1;
                if model_f > max_f {
                    model_exh = true;
                }
                assert_eq!(
                    (enc.candidates_charged(), enc.bytes_charged(), enc.findings_charged(), enc.exhausted()),
                    (model_c, model_b, model_f, model_exh)
                );
            }

            assert_eq!(
                (budget.candidates_charged(), budget.bytes_charged(), budget.findings_charged(), budget.exhausted()),
                (model_c, model_b, model_f, model_exh)
            );
        }
        assert!(budget.exhausted());

        // Saturating overflow at MAX must latch exhausted rather than wrapping downward.
        let mut near_max = CandidateBudget::new(usize::MAX, u64::MAX, usize::MAX);
        near_max.charged_bytes = u64::MAX - 2;
        assert!(!charge_entry(&mut near_max, b"12").exhausted());
        assert_eq!(near_max.bytes_charged(), u64::MAX);
        assert_eq!(near_max.candidates_charged(), 1);
        assert_eq!(near_max.findings_charged(), 0);
        assert!(charge_entry(&mut near_max, b"3").exhausted());
        assert_eq!(near_max.bytes_charged(), u64::MAX);
        assert_eq!(near_max.candidates_charged(), 2);
        assert_eq!(near_max.findings_charged(), 0);

        let mut near_max_candidates = CandidateBudget::new(usize::MAX, u64::MAX, usize::MAX);
        near_max_candidates.charged_candidates = usize::MAX;
        assert!(charge_entry(&mut near_max_candidates, b"").exhausted());
        assert_eq!(near_max_candidates.candidates_charged(), usize::MAX);
        assert_eq!(near_max_candidates.bytes_charged(), 0);
        assert_eq!(near_max_candidates.findings_charged(), 0);

        let mut near_max_findings = CandidateBudget::new(usize::MAX, u64::MAX, usize::MAX);
        near_max_findings.charged_findings = usize::MAX;
        let mut enc = charge_entry(&mut near_max_findings, b"");
        assert!(!enc.exhausted());
        enc.charge_finding();
        assert!(enc.exhausted());
        assert!(near_max_findings.exhausted());
        assert_eq!(near_max_findings.findings_charged(), usize::MAX);
        assert_eq!(near_max_findings.candidates_charged(), 1);
        assert_eq!(near_max_findings.bytes_charged(), 0);
    }

    #[test]
    fn exhaustion_at_candidate_count_limit_independently() {
        let mut budget = CandidateBudget::new(2, 10_000, 100);
        assert!(!budget.exhausted());

        assert!(!charge_entry(&mut budget, b"aa").exhausted());
        assert!(!charge_entry(&mut budget, b"bb").exhausted());
        assert_eq!(budget.candidates_charged(), 2);
        assert_eq!(budget.bytes_charged(), 4);
        assert_eq!(budget.findings_charged(), 0);

        assert!(charge_entry(&mut budget, b"cc").exhausted());
        assert!(budget.exhausted());
        assert_eq!(budget.candidates_charged(), 3);
        assert_eq!(budget.bytes_charged(), 6);
        assert_eq!(budget.findings_charged(), 0);

        // Zero candidate limit starts unexhausted and exhausts on the first candidate.
        let mut zero = CandidateBudget::new(0, 10_000, 100);
        assert!(!zero.exhausted());
        assert!(charge_entry(&mut zero, b"").exhausted());
        assert_eq!(zero.candidates_charged(), 1);
        assert_eq!(zero.bytes_charged(), 0);
        assert_eq!(zero.findings_charged(), 0);
    }

    #[test]
    fn exhaustion_at_retained_bytes_limit_independently() {
        let mut budget = CandidateBudget::new(100, 10, 100);
        assert!(!budget.exhausted());

        assert!(!charge_entry(&mut budget, b"1234").exhausted());
        assert!(!charge_entry(&mut budget, b"567890").exhausted());
        assert_eq!(budget.bytes_charged(), 10);
        assert_eq!(budget.candidates_charged(), 2);

        // A zero-byte raw candidate does not cross the byte limit when already at 10.
        assert!(!charge_entry(&mut budget, b"").exhausted());
        assert_eq!(budget.candidates_charged(), 3);
        assert_eq!(budget.bytes_charged(), 10);

        // One more byte crosses the retained-byte limit while count and findings stay far below.
        assert!(charge_entry(&mut budget, b"x").exhausted());
        assert!(budget.exhausted());
        assert_eq!(budget.bytes_charged(), 11);
        assert_eq!(budget.candidates_charged(), 4);
        assert_eq!(budget.findings_charged(), 0);

        // Zero byte limit tolerates an empty candidate and exhausts on a non-empty one.
        let mut zero = CandidateBudget::new(100, 0, 100);
        assert!(!zero.exhausted());
        assert!(!charge_entry(&mut zero, b"").exhausted());
        assert!(charge_entry(&mut zero, b"a").exhausted());
        assert_eq!(zero.candidates_charged(), 2);
        assert_eq!(zero.bytes_charged(), 1);
        assert_eq!(zero.findings_charged(), 0);
    }

    #[test]
    fn exhaustion_at_finding_cap_independently() {
        let mut budget = CandidateBudget::new(100, 10_000, 2);
        assert!(!budget.exhausted());

        for _ in 0..4 {
            assert!(!charge_entry(&mut budget, b"ok").exhausted());
        }
        assert_eq!(budget.candidates_charged(), 4);
        assert_eq!(budget.bytes_charged(), 8);
        assert_eq!(budget.findings_charged(), 0);

        let mut enc = charge_entry(&mut budget, b"ok");
        assert!(!enc.exhausted());
        enc.charge_finding();
        assert!(!enc.exhausted());
        enc.charge_finding();
        assert!(!enc.exhausted());
        assert_eq!(enc.findings_charged(), 2);

        enc.charge_finding();
        assert!(enc.exhausted());

        assert!(budget.exhausted());
        assert_eq!(budget.findings_charged(), 3);
        assert_eq!(budget.candidates_charged(), 5);
        assert_eq!(budget.bytes_charged(), 10);

        // Zero finding cap starts unexhausted and exhausts on the first finding.
        let mut zero = CandidateBudget::new(100, 10_000, 0);
        assert!(!zero.exhausted());
        let mut enc = charge_entry(&mut zero, b"ok");
        assert!(!enc.exhausted());
        enc.charge_finding();
        assert!(enc.exhausted());
        assert!(zero.exhausted());
        assert_eq!(zero.candidates_charged(), 1);
        assert_eq!(zero.bytes_charged(), 2);
        assert_eq!(zero.findings_charged(), 1);
    }

    #[test]
    fn cost_basis_is_raw_length_not_normalized_length() {
        // Case 1: character references expand to a much shorter normalized string.
        with_first_element_attrs(r#"<arcTo wR="&#x31;&#x30;.&#x35;"/>"#, |attrs| {
            let attr = &attrs[0];
            let raw_len = attr.value.len() as u64;
            let norm = AttrValue::from_attribute(attr).unwrap();
            let norm_len = norm.operative().unwrap().len() as u64;
            assert!(norm_len < raw_len, "fixture must normalize strictly shorter than raw");

            // Byte limit sits strictly between normalized length and raw length: charging on raw
            // length must exhaust, whereas charging on normalized length would falsely stay open.
            let mut budget = CandidateBudget::new(100, norm_len + 1, 100);
            budget.charge(RawCandidate::from_attribute(attr));
            assert_eq!(budget.bytes_charged(), raw_len);
            assert!(budget.exhausted());
        });

        // Case 2: predefined XML entities expand to single characters.
        with_first_element_attrs(r#"<e v="&amp;&lt;&gt;&quot;&apos;"/>"#, |attrs| {
            let attr = &attrs[0];
            let raw_len = attr.value.len() as u64;
            let norm = AttrValue::from_attribute(attr).unwrap();
            let norm_len = norm.operative().unwrap().len() as u64;
            assert!(norm_len < raw_len);

            let mut budget = CandidateBudget::new(100, raw_len, 100);
            budget.charge(RawCandidate::from_attribute(attr));
            assert_eq!(budget.bytes_charged(), raw_len);
            assert!(!budget.exhausted());
        });

        // Case 3: literal CRLF normalizes to a single space (shorter by 1 byte).
        with_first_element_attrs("<e v=\"a\r\nb\"/>", |attrs| {
            let attr = &attrs[0];
            let raw_len = attr.value.len() as u64;
            let norm = AttrValue::from_attribute(attr).unwrap();
            let norm_len = norm.operative().unwrap().len() as u64;
            assert!(norm_len < raw_len);

            let mut budget = CandidateBudget::new(100, norm_len, 100);
            budget.charge(RawCandidate::from_attribute(attr));
            assert_eq!(budget.bytes_charged(), raw_len);
            assert!(budget.exhausted());
        });

        // Case 4: general-entity-obscured attribute (withheld by AttrValue::operative) still
        // charges its raw byte length at encounter via from_attribute.
        with_first_element_attrs(r#"<e v="&customEntity;"/>"#, |attrs| {
            let attr = &attrs[0];
            let raw_len = attr.value.len() as u64;
            let norm = AttrValue::from_attribute(attr).unwrap();
            assert!(norm.is_obscured());
            assert!(norm.operative().is_none());

            let mut via_attr = CandidateBudget::new(100, 1000, 100);
            via_attr.charge(RawCandidate::from_attribute(attr));
            assert_eq!(via_attr.candidates_charged(), 1);
            assert_eq!(via_attr.bytes_charged(), raw_len);
            assert!(!via_attr.exhausted());
        });
    }

    #[test]
    fn from_entry_handles_missing_empty_and_present_bytes() {
        let missing = entry_with_bytes(None);
        assert!(RawCandidate::from_entry(&missing).is_none());

        let mut budget = CandidateBudget::new(10, 100, 10);

        let empty = entry_with_bytes(Some(b""));
        let empty_candidate = RawCandidate::from_entry(&empty).unwrap();
        budget.charge(empty_candidate);
        assert_eq!(budget.candidates_charged(), 1);
        assert_eq!(budget.bytes_charged(), 0);
        assert!(!budget.exhausted());

        let present = entry_with_bytes(Some(b"hello world"));
        let present_candidate = RawCandidate::from_entry(&present).unwrap();
        budget.charge(present_candidate);
        assert_eq!(budget.candidates_charged(), 2);
        assert_eq!(budget.bytes_charged(), 11);
        assert!(!budget.exhausted());
    }

    /// Compile-time pin asserting that neither `RawCandidate` nor `CandidateBudget` implements
    /// `Clone` — and therefore neither implements `Copy`, since `Copy` requires `Clone`.
    ///
    /// Uses trait-ambiguity resolution: `AmbiguousIfClone<()>` has a blanket impl for every type,
    /// while `AmbiguousIfClone<u8>` is implemented only when `T: Clone`. Calling
    /// `<T as AmbiguousIfClone<_>>::assert_not_clone()` resolves unambiguously to the blanket impl
    /// iff `T` does not implement `Clone`; adding `Clone` (or `Copy`) makes the type parameter
    /// ambiguous and fails test compilation.
    #[test]
    fn raw_candidate_and_budget_do_not_implement_clone_or_copy() {
        trait AmbiguousIfClone<A> {
            fn assert_not_clone() {}
        }
        impl<T: ?Sized> AmbiguousIfClone<()> for T {}
        impl<T: Clone> AmbiguousIfClone<u8> for T {}

        <RawCandidate<'_> as AmbiguousIfClone<_>>::assert_not_clone();
        <CandidateBudget as AmbiguousIfClone<_>>::assert_not_clone();
    }
}
