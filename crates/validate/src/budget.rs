//! Monotonic candidate budget meter for structural validation checks (G3).
//!
//! Each check declares three limits matching [`crate::Limits`]: candidate count
//! (`facts`/`entries`), retained raw bytes (`part_bytes`/`total_bytes`), and finding cap
//! (`findings_per_rule`). Charging happens at encounter before any admission or withholding
//! decision, on a single cost basis (raw unnormalized attribute or part byte length), with no
//! refund, release, reset, or out-of-order charging API.

use quick_xml::events::attributes::Attribute;

/// Raw, unnormalized source slice for a single encountered candidate.
///
/// Cost is computed strictly from the raw byte length of the XML attribute value or package part
/// slice before any XML 1.0 normalization, character/entity reference expansion, trimming, or
/// decoding. Normalized types such as [`crate::xml::AttrValue`] are intentionally not accepted.
#[derive(Clone, Copy)]
pub(crate) struct RawCandidate<'a>(&'a [u8]);

impl<'a> RawCandidate<'a> {
    /// Construct a candidate from a `quick-xml` attribute's raw value bytes, before XML 1.0
    /// attribute-value normalization or reference expansion.
    pub(crate) fn from_attribute(attr: &'a Attribute<'_>) -> Self {
        Self(attr.value.as_ref())
    }

    /// Construct a candidate from a raw, unnormalized UTF-8 XML attribute slice (for example, the
    /// `raw_source` slice returned by [`crate::scan::dml_attr_value`]).
    pub(crate) fn from_raw_attr(raw: &'a str) -> Self {
        Self(raw.as_bytes())
    }

    /// Construct a candidate from a raw package part byte slice.
    pub(crate) fn from_part(bytes: &'a [u8]) -> Self {
        Self(bytes)
    }

    /// Raw byte length charged against the retained-byte limit.
    pub(crate) fn raw_len(self) -> u64 {
        u64::try_from(self.0.len()).unwrap_or(u64::MAX)
    }
}

/// Monotonic resource meter for a single validation check (G3).
///
/// Tracks the three limits a check declares:
/// - candidate count (`max_candidates`, matching `Limits::facts` / `Limits::entries`),
/// - retained raw bytes (`max_retained_bytes`, matching `Limits::part_bytes` / `Limits::total_bytes`),
/// - finding cap (`max_findings`, matching `Limits::findings_per_rule`).
///
/// Structural invariants:
/// - [`Self::charge`] is called at encounter, before any admission or withholding decision, and
///   charges raw unnormalized byte length only.
/// - Charging is strictly monotonic: there is no refund, release, reset, or decrement method, and
///   neither `Clone` nor `Copy` is implemented so callers cannot snapshot and roll back a budget.
/// - Out-of-order retroactive charging is unrepresentable: every charge appends to the running
///   totals in encounter order.
/// - Exhaustion is a latched, queryable state ([`Self::exhausted`]), never an error.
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

    /// Charge one encountered candidate against the candidate-count and retained-byte limits.
    ///
    /// Call this at encounter, before any admission, classification, or withholding decision.
    /// Cost is computed strictly from [`RawCandidate::raw_len`]. Once any limit is exceeded,
    /// [`Self::exhausted`] latches to `true` permanently.
    pub(crate) fn charge(&mut self, candidate: RawCandidate<'_>) {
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
    }

    /// Charge one finding against the finding cap.
    ///
    /// Charging is monotonic and permanent: once spent, a finding slot cannot be refunded, and
    /// exceeding `max_findings` latches [`Self::exhausted`] to `true`.
    pub(crate) fn charge_finding(&mut self) {
        match self.charged_findings.checked_add(1) {
            Some(next) => {
                self.charged_findings = next;
                if next > self.max_findings {
                    self.exhausted = true;
                }
            }
            None => {
                self.charged_findings = usize::MAX;
                self.exhausted = true;
            }
        }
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
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::{CandidateBudget, RawCandidate};
    use crate::xml::AttrValue;
    use quick_xml::{Reader, events::Event};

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
    fn charge_at_encounter_ordering_makes_withholding_neutral() {
        // Two passes over the same stream of candidates: pass A admits the first candidate,
        // pass B withholds it after charging at encounter. Every later candidate must observe
        // the exact same charged totals and exhaustion state in both passes.
        let stream: &[&[u8]] = &[b"123456", b"7890", b"ab"];

        let run = |withhold_first: bool| -> Vec<(usize, u64, bool)> {
            let mut budget = CandidateBudget::new(10, 10, 10);
            let mut trace = Vec::new();
            for (idx, raw) in stream.iter().enumerate() {
                budget.charge(RawCandidate::from_part(raw));
                let _admitted = !(withhold_first && idx == 0) && !budget.exhausted();
                trace.push((budget.candidates_charged(), budget.bytes_charged(), budget.exhausted()));
            }
            trace
        };

        let admitted_trace = run(false);
        let withheld_trace = run(true);
        assert_eq!(admitted_trace, withheld_trace);
        assert!(!admitted_trace[0].2);
        assert!(!admitted_trace[1].2);
        assert!(admitted_trace[2].2);

        // Encounter order is structural: swapping a large and small candidate changes which
        // encounter crosses the byte limit, with no way to reorder charges retroactively.
        let mut large_first = CandidateBudget::new(10, 5, 10);
        large_first.charge(RawCandidate::from_part(b"123456"));
        assert!(large_first.exhausted());
        large_first.charge(RawCandidate::from_part(b"a"));
        assert!(large_first.exhausted());

        let mut small_first = CandidateBudget::new(10, 5, 10);
        small_first.charge(RawCandidate::from_part(b"a"));
        assert!(!small_first.exhausted());
        small_first.charge(RawCandidate::from_part(b"123456"));
        assert!(small_first.exhausted());
        assert_eq!(large_first.bytes_charged(), small_first.bytes_charged());
        assert_eq!(large_first.candidates_charged(), small_first.candidates_charged());
    }

    #[test]
    fn charging_is_monotonic_across_all_sequences_and_overflow() {
        let mut budget = CandidateBudget::new(3, 12, 2);
        let mut prev_c = budget.candidates_charged();
        let mut prev_b = budget.bytes_charged();
        let mut prev_f = budget.findings_charged();
        let mut was_exhausted = budget.exhausted();

        let actions: &[Option<&[u8]>] =
            &[Some(b""), Some(b"abcd"), None, Some(b"efghijkl"), None, Some(b"oversize-trigger"), None, Some(b""), Some(b"after-exhaustion"), None];

        for action in actions {
            match action {
                Some(raw) => budget.charge(RawCandidate::from_part(raw)),
                None => budget.charge_finding(),
            }
            assert!(budget.candidates_charged() >= prev_c);
            assert!(budget.bytes_charged() >= prev_b);
            assert!(budget.findings_charged() >= prev_f);
            if was_exhausted {
                assert!(budget.exhausted(), "exhaustion must never clear");
            }
            prev_c = budget.candidates_charged();
            prev_b = budget.bytes_charged();
            prev_f = budget.findings_charged();
            was_exhausted = budget.exhausted();
        }
        assert!(budget.exhausted());

        // Saturating overflow at MAX must latch exhausted rather than wrapping downward.
        let mut near_max = CandidateBudget::new(usize::MAX, u64::MAX, usize::MAX);
        near_max.charged_bytes = u64::MAX - 2;
        near_max.charge(RawCandidate::from_part(b"12"));
        assert!(!near_max.exhausted());
        assert_eq!(near_max.bytes_charged(), u64::MAX);
        near_max.charge(RawCandidate::from_part(b"3"));
        assert!(near_max.exhausted());
        assert_eq!(near_max.bytes_charged(), u64::MAX);

        let mut near_max_candidates = CandidateBudget::new(usize::MAX, u64::MAX, usize::MAX);
        near_max_candidates.charged_candidates = usize::MAX;
        near_max_candidates.charge(RawCandidate::from_part(b""));
        assert!(near_max_candidates.exhausted());
        assert_eq!(near_max_candidates.candidates_charged(), usize::MAX);

        let mut near_max_findings = CandidateBudget::new(usize::MAX, u64::MAX, usize::MAX);
        near_max_findings.charged_findings = usize::MAX;
        near_max_findings.charge_finding();
        assert!(near_max_findings.exhausted());
        assert_eq!(near_max_findings.findings_charged(), usize::MAX);
    }

    #[test]
    fn exhaustion_at_candidate_count_limit_independently() {
        let mut budget = CandidateBudget::new(2, 10_000, 100);
        assert!(!budget.exhausted());

        budget.charge(RawCandidate::from_part(b"aa"));
        assert!(!budget.exhausted());
        budget.charge(RawCandidate::from_part(b"bb"));
        assert!(!budget.exhausted());
        assert_eq!(budget.candidates_charged(), 2);

        budget.charge(RawCandidate::from_part(b"cc"));
        assert!(budget.exhausted());
        assert_eq!(budget.candidates_charged(), 3);
        assert!(budget.bytes_charged() < 10_000);
        assert_eq!(budget.findings_charged(), 0);

        // Zero candidate limit starts unexhausted and exhausts on the first candidate.
        let mut zero = CandidateBudget::new(0, 10_000, 100);
        assert!(!zero.exhausted());
        zero.charge(RawCandidate::from_part(b""));
        assert!(zero.exhausted());
    }

    #[test]
    fn exhaustion_at_retained_bytes_limit_independently() {
        let mut budget = CandidateBudget::new(100, 10, 100);
        assert!(!budget.exhausted());

        budget.charge(RawCandidate::from_part(b"1234"));
        assert!(!budget.exhausted());
        budget.charge(RawCandidate::from_part(b"567890"));
        assert!(!budget.exhausted());
        assert_eq!(budget.bytes_charged(), 10);

        // A zero-byte raw candidate does not cross the byte limit when already at 10.
        budget.charge(RawCandidate::from_part(b""));
        assert!(!budget.exhausted());

        // One more byte crosses the retained-byte limit while count and findings stay far below.
        budget.charge(RawCandidate::from_part(b"x"));
        assert!(budget.exhausted());
        assert_eq!(budget.bytes_charged(), 11);
        assert!(budget.candidates_charged() < 100);
        assert_eq!(budget.findings_charged(), 0);

        // Zero byte limit tolerates an empty candidate and exhausts on a non-empty one.
        let mut zero = CandidateBudget::new(100, 0, 100);
        assert!(!zero.exhausted());
        zero.charge(RawCandidate::from_part(b""));
        assert!(!zero.exhausted());
        zero.charge(RawCandidate::from_part(b"a"));
        assert!(zero.exhausted());
    }

    #[test]
    fn exhaustion_at_finding_cap_independently() {
        let mut budget = CandidateBudget::new(100, 10_000, 2);
        assert!(!budget.exhausted());

        for _ in 0..5 {
            budget.charge(RawCandidate::from_part(b"ok"));
        }
        assert!(!budget.exhausted());

        budget.charge_finding();
        assert!(!budget.exhausted());
        budget.charge_finding();
        assert!(!budget.exhausted());
        assert_eq!(budget.findings_charged(), 2);

        budget.charge_finding();
        assert!(budget.exhausted());
        assert_eq!(budget.findings_charged(), 3);
        assert!(budget.candidates_charged() < 100);
        assert!(budget.bytes_charged() < 10_000);

        // Zero finding cap starts unexhausted and exhausts on the first finding.
        let mut zero = CandidateBudget::new(100, 10_000, 0);
        assert!(!zero.exhausted());
        zero.charge(RawCandidate::from_part(b"ok"));
        assert!(!zero.exhausted());
        zero.charge_finding();
        assert!(zero.exhausted());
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
        // charges its raw byte length at encounter via from_attribute and from_raw_attr.
        with_first_element_attrs(r#"<e v="&customEntity;"/>"#, |attrs| {
            let attr = &attrs[0];
            let raw_str = std::str::from_utf8(attr.value.as_ref()).unwrap();
            let norm = AttrValue::from_attribute(attr).unwrap();
            assert!(norm.is_obscured());
            assert!(norm.operative().is_none());

            let mut via_attr = CandidateBudget::new(100, 1000, 100);
            via_attr.charge(RawCandidate::from_attribute(attr));

            let mut via_raw_str = CandidateBudget::new(100, 1000, 100);
            via_raw_str.charge(RawCandidate::from_raw_attr(raw_str));

            assert_eq!(via_attr.bytes_charged(), raw_str.len() as u64);
            assert_eq!(via_raw_str.bytes_charged(), raw_str.len() as u64);
        });
    }
}
