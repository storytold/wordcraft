//! Bounded, non-materializing admission for the validator's TIFF pixel check.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque, hash_map::Entry};

use craft_image_codecs::CodecError;
use craft_tiff::{ByteOrder, EntrySpan, FieldType, ParseOptions, Tiff, directory_entries, entry_span, tags};

/// A bound of the validator's own admission (depth, directory count, entry count) was reached: the graph was not
/// fully assessed, which is no evidence that it is malformed, so alone it is a lost assessment (`Limited`), never a grade.
fn bound_reason(what: &str) -> String {
    format!("TIFF directory {what} bound")
}

/// Outcome of bounded TIFF directory-graph admission.
pub(crate) enum Admission<'a> {
    /// Complete acyclic directory graph within all bounds: payload slice and main-chain IFD offsets.
    Admitted(&'a [u8], Vec<u64>),
    /// A decisive defect (cycle or malformed directory/pointer) was established within the examined
    /// subgraph. If a traversal bound was also hit on an unexplored branch, the payload names it so the
    /// caller can disclose lost coverage without withdrawing the established defect.
    MalformedOrCyclic(Option<String>),
    /// No decisive defect was established within the examined subgraph, and a traversal bound
    /// stopped further exploration.
    Limited(String),
}

/// Outcome of resuming a paused bounded TIFF directory-graph admission walk.
pub(crate) enum OwnedAdmission {
    /// Complete acyclic directory graph within all bounds (unreachable for a paused walk).
    Admitted,
    /// A decisive defect (cycle or malformed directory/pointer) was established within the examined subgraph.
    MalformedOrCyclic(Option<String>),
    /// No decisive defect was established within the examined subgraph, and a traversal bound stopped further exploration.
    Limited(String),
}

/// Outcome of starting a bounded TIFF directory-graph admission walk on a borrowed slice.
/// Only walks that actually pause at a continuation point copy the live payload slice into an
/// owned `'static` buffer so callers can keep reusing a single scratch buffer across candidates.
pub(crate) enum AdmissionStep<'a> {
    /// Admission completed within its initial pass (borrowing the input slice).
    Done(Admission<'a>),
    /// The walk reached a continuation point (a malformed directory/pointer or per-branch bound)
    /// while more queued directories remain. Owns a compact copy of the live TIFF slice so
    /// deferring continuation never retains excess capacity from a caller's reusable scratch buffer.
    Paused(Box<PausedWalk<'static>>),
}

/// Resumable state of a TIFF directory-graph walk paused at a continuation point.
pub(crate) struct PausedWalk<'a> {
    walk: DirectoryWalk<'a>,
    root_offset: u64,
    queue: VecDeque<(u64, bool, usize)>,
    visited: HashSet<(u64, bool)>,
    nearest: HashMap<u64, usize>,
    children_of: HashMap<u64, Vec<u64>>,
    pending_chain_members: HashSet<u64>,
    chain_next: HashMap<u64, u64>,
    malformed: bool,
    bound_hit: Option<String>,
}

enum DirOutcome<T> {
    Ok(T),
    Malformed,
    /// A per-branch bound (such as one directory's entry limit) stopped this directory without
    /// exhausting the global walk budgets; other queued branches may still be examined.
    BranchBound(String),
    /// A global bound (directory count, total entries, or work/byte budget) stopped further parsing.
    GlobalBound(String),
}

enum ChildrenStatus {
    Complete,
    Malformed,
    Limited(String),
}

enum FailedDir {
    Malformed,
    BranchBound(String),
}

/// What the codec will read for a complete TIFF: everything up to its last referenced byte (bytes after that are
/// padding of any content and any length), with the directories of its main chain in order: the first directory and
/// each `next` target. This is the ONE authority for which directories are main-chain pages; the page the validator
/// assesses is chosen from it (a directory first reached as a SubIFD stays a main-chain page).
pub(crate) fn payload(bytes: &[u8], mut reserve: impl FnMut(u64) -> Result<(), CodecError>) -> Result<Admission<'_>, CodecError> {
    let mut state = init_walk(bytes, ParseOptions::default())?;
    state.run_phase1(&mut reserve, false)?;
    Ok(state.finish_phase2())
}

/// Begin bounded TIFF directory-graph admission on a borrowed slice, pausing at the first
/// continuation point if other queued branches remain. Only when the walk actually pauses is the
/// live slice copied into a compact owned buffer, leaving the caller's scratch buffer reusable.
pub(crate) fn start<'a>(bytes: &'a [u8], reserve: &mut impl FnMut(u64) -> Result<(), CodecError>) -> Result<AdmissionStep<'a>, CodecError> {
    let mut state = init_walk(bytes, ParseOptions::default())?;
    if state.run_phase1(reserve, true)? {
        Ok(AdmissionStep::Paused(Box::new(state.into_owned())))
    } else {
        Ok(AdmissionStep::Done(state.finish_phase2()))
    }
}

fn init_walk(bytes: &[u8], limits: ParseOptions) -> Result<PausedWalk<'_>, CodecError> {
    init_walk_cow(Cow::Borrowed(bytes), limits)
}

fn init_walk_cow<'a>(bytes: Cow<'a, [u8]>, limits: ParseOptions) -> Result<PausedWalk<'a>, CodecError> {
    observation_contract! {
        rules: "-";
        collections: "type.HashMap*6,type.HashSet*3";
        scope: "the TIFF directory graph within the part byte and metadata limits";
        loss: "header failure, malformed directory or metadata budget";
        fallback: "leave the image unassessed";
        package_loss: "independent";
    }

    let Some((order, big)) = Tiff::sniff(&bytes) else {
        return Err(CodecError::Malformed { format: craft_image_codecs::Format::Tiff, message: "not a TIFF or BigTIFF header".into() });
    };
    let walk = DirectoryWalk {
        bytes,
        order,
        big,
        limits,
        parsed: HashMap::new(),
        examined_dirs: HashSet::new(),
        failed_dirs: HashMap::new(),
        value_spans: HashMap::new(),
        entries: 0,
        end: if big { 16 } else { 8 },
    };
    let malformed_root =
        || CodecError::Malformed { format: craft_image_codecs::Format::Tiff, message: "the first TIFF directory is missing or cut off".into() };
    let root_offset = walk.offset(if big { 8 } else { 4 }).filter(|&offset| offset != 0).ok_or_else(malformed_root)?;
    directory_entries(&walk.bytes, root_offset, order, big, walk.limits.max_entries).map_err(|_| malformed_root())?;
    Ok(PausedWalk {
        walk,
        root_offset,
        queue: VecDeque::from([(root_offset, true, 0usize)]),
        visited: HashSet::new(),
        nearest: HashMap::new(),
        children_of: HashMap::new(),
        pending_chain_members: HashSet::new(),
        chain_next: HashMap::new(),
        malformed: false,
        bound_hit: None,
    })
}

impl PausedWalk<'static> {
    /// Resume a paused walk to completion using the caller's remaining reservation budget.
    pub(crate) fn resume(mut self, reserve: &mut impl FnMut(u64) -> Result<(), CodecError>) -> Result<OwnedAdmission, CodecError> {
        self.run_phase1(reserve, false)?;
        Ok(self.finish_phase2_owned())
    }
}

impl<'a> PausedWalk<'a> {
    /// Detach a paused walk from its borrowed slice by copying the whole slice it was given.
    /// A resumed walk may still read any range of it, so the copy cannot be cut at the current
    /// high-water mark; it is held until the deferred media checks finish.
    fn into_owned(self) -> PausedWalk<'static> {
        observation_contract! {
            rules: "-";
            collections: "field.chain_next*1,field.children_of*1,field.entries*1,field.examined_dirs*1,field.failed_dirs*1,field.nearest*1,field.parsed*1,field.pending_chain_members*1,field.queue*1,field.value_spans*1,field.visited*1";
            scope: "detach a paused TIFF directory walk from a borrowed scratch slice by copying the whole slice";
            loss: "none";
            fallback: "none";
            package_loss: "independent";
        }
        PausedWalk {
            walk: DirectoryWalk {
                bytes: Cow::Owned(self.walk.bytes.into_owned()),
                order: self.walk.order,
                big: self.walk.big,
                limits: self.walk.limits,
                parsed: self.walk.parsed,
                examined_dirs: self.walk.examined_dirs,
                failed_dirs: self.walk.failed_dirs,
                value_spans: self.walk.value_spans,
                entries: self.walk.entries,
                end: self.walk.end,
            },
            root_offset: self.root_offset,
            queue: self.queue,
            visited: self.visited,
            nearest: self.nearest,
            children_of: self.children_of,
            pending_chain_members: self.pending_chain_members,
            chain_next: self.chain_next,
            malformed: self.malformed,
            bound_hit: self.bound_hit,
        }
    }

    /// Whether this paused walk has already established a malformed defect before pausing.
    pub(crate) fn has_established_defect(&self) -> bool {
        self.malformed
    }

    /// Record that a decoded pointer has established `offset` as a chain member, and immediately
    /// install `chain_next` edges across any already-examined directories reachable through its
    /// cached `next` links so a later global stop cannot drop an already-established cycle.
    fn establish_chain_role(&mut self, mut offset: u64) {
        observation_contract! {
            rules: "-";
            collections: "field.chain_next*1,field.parsed*1,field.pending_chain_members*2";
            scope: "chain edges of already-examined TIFF directories whose chain role is established";
            loss: "unexamined targets remain outside the established subgraph";
            fallback: "leave unexamined targets pending for bounded examination";
            package_loss: "independent";
        }

        loop {
            let Some(&(_, next)) = self.walk.parsed.get(&offset) else {
                self.pending_chain_members.insert(offset);
                break;
            };
            self.pending_chain_members.remove(&offset);
            if next == 0 || self.chain_next.insert(offset, next).is_some() {
                break;
            }
            offset = next;
        }
    }

    /// Phase 1: reach every directory once per role (chain member or single), nearest first.
    /// `next` keeps the depth (a chain is one level); a pointer to a child adds one.
    /// Returns `Ok(true)` when paused at a continuation point with queued work remaining.
    fn run_phase1(&mut self, reserve: &mut impl FnMut(u64) -> Result<(), CodecError>, pause_on_continuation: bool) -> Result<bool, CodecError> {
        observation_contract! {
            rules: "-";
            collections: "field.children_of*1,field.nearest*1,field.pending_chain_members*1,field.queue*7,field.visited*1";
            scope: "the TIFF directory graph within the directory, entry, depth and work bounds";
            loss: "directory cycle, malformed directory or metadata budget";
            fallback: "leave the image unassessed";
            package_loss: "independent";
        }

        while let Some((offset, chain, depth)) = self.queue.pop_front() {
            if !self.visited.insert((offset, chain)) {
                continue;
            }
            if *self.nearest.entry(offset).or_insert(depth) > self.walk.limits.max_depth {
                self.bound_hit.get_or_insert_with(|| bound_reason("depth"));
                if pause_on_continuation && !self.queue.is_empty() {
                    return Ok(true);
                }
                continue;
            }
            let (tags, next) = match self.walk.directory(offset, reserve)? {
                DirOutcome::Ok(dir) => dir,
                DirOutcome::Malformed => {
                    self.malformed = true;
                    if pause_on_continuation && !self.queue.is_empty() {
                        return Ok(true);
                    }
                    continue;
                }
                DirOutcome::BranchBound(reason) => {
                    self.bound_hit.get_or_insert(reason);
                    if pause_on_continuation && !self.queue.is_empty() {
                        return Ok(true);
                    }
                    continue;
                }
                DirOutcome::GlobalBound(reason) => {
                    self.bound_hit.get_or_insert(reason);
                    break;
                }
            };
            // Preserve any established chain edge immediately so a later budget stop cannot erase it.
            if chain || self.pending_chain_members.remove(&offset) {
                self.establish_chain_role(offset);
            }
            if chain && next != 0 {
                self.queue.push_front((next, true, depth));
            }
            if let Entry::Vacant(slot) = self.children_of.entry(offset) {
                match self.walk.record_image_data(&tags, reserve) {
                    Ok(()) => {}
                    Err(CodecError::LimitExceeded(reason)) => {
                        self.bound_hit.get_or_insert(reason);
                        break;
                    }
                    Err(err) => return Err(err),
                }
                let (children, status) = self.walk.children(&tags, reserve)?;
                slot.insert(children.iter().map(|&(child, _)| child).collect());
                // A decoded SubIFD pointer establishes its target's chain role immediately; install
                // the cached `next` edge for any already-examined target before queue order or a
                // later global stop can exit the walk.
                for &(child, child_chain) in &children {
                    if child_chain {
                        self.establish_chain_role(child);
                    }
                }
                match status {
                    ChildrenStatus::Complete => {
                        self.queue.extend(children.into_iter().map(|(child, chain)| (child, chain, depth + 1)));
                    }
                    ChildrenStatus::Malformed => {
                        self.malformed = true;
                        if pause_on_continuation && !self.queue.is_empty() {
                            return Ok(true);
                        }
                    }
                    ChildrenStatus::Limited(reason) => {
                        self.bound_hit.get_or_insert(reason);
                        break;
                    }
                }
            }
        }
        Ok(false)
    }

    /// Phase 2: a directory with a path back to itself in the examined subgraph is a cycle
    /// (depth-first, three colours). Runs even when a traversal bound stopped unexplored branches
    /// so an established cycle is never withdrawn by an unrelated bound hit.
    ///
    /// This is the ONLY cycle computation. The graph's edges are every SubIFD, Exif, GPS and Interop
    /// pointer, and the `next` pointer of every directory that is read as a chain member (the first
    /// directory, a `next` target or a SubIFD target; Exif, GPS and Interop directories are single
    /// directories whose `next` nothing follows). Reaching a directory again is free whatever route
    /// it took, deeper routes included; only a directory that reaches itself rejects.
    fn finish_phase2_result(&self) -> Result<(usize, Vec<u64>), Result<Option<String>, String>> {
        observation_contract! {
            rules: "-";
            collections: "field.chain_next*2,field.children_of*1,field.parsed*1,type.HashMap*2,type.Vec*2";
            scope: "the examined TIFF directory subgraph and its main chain";
            loss: "directory cycle, malformed directory or metadata budget";
            fallback: "leave the image unassessed";
            package_loss: "independent";
        }

        let mut cyclic = false;
        let successors = |offset: u64| -> Vec<u64> {
            self.children_of.get(&offset).into_iter().flatten().copied().chain(self.chain_next.get(&offset).copied()).collect()
        };
        // `false`: open on the current path; `true`: finished, with no path back to itself.
        let mut colour: HashMap<u64, bool> = HashMap::from([(self.root_offset, false)]);
        let mut stack = vec![(self.root_offset, successors(self.root_offset).into_iter())];
        while let Some((offset, rest)) = stack.last_mut() {
            let offset = *offset;
            match rest.next().map(|target| (target, colour.get(&target).copied())) {
                Some((_, Some(false))) => {
                    cyclic = true;
                    break;
                }
                Some((target, None)) => {
                    colour.insert(target, false);
                    stack.push((target, successors(target).into_iter()));
                }
                Some(_) => {}
                None => {
                    colour.insert(offset, true);
                    stack.pop();
                }
            }
        }
        if self.malformed || cyclic {
            return Err(Ok(self.bound_hit.clone()));
        }
        if let Some(reason) = &self.bound_hit {
            return Err(Err(reason.clone()));
        }
        // The main chain: the first directory and each `next` target. The graph is acyclic here.
        let mut main_chain = vec![self.root_offset];
        while let Some(&next) = main_chain.last().and_then(|at| self.chain_next.get(at)) {
            if main_chain.len() > self.walk.parsed.len() {
                break;
            }
            main_chain.push(next);
        }
        // Every range the codec reads is named by the walk, so what follows its end is padding of any content.
        let end = usize::try_from(self.walk.end).unwrap_or(usize::MAX).min(self.walk.bytes.len());
        Ok((end, main_chain))
    }

    fn finish_phase2(self) -> Admission<'a> {
        match self.finish_phase2_result() {
            Ok((end, main_chain)) => match self.walk.bytes {
                Cow::Borrowed(bytes) => match bytes.get(..end) {
                    Some(payload) => Admission::Admitted(payload, main_chain),
                    None => Admission::MalformedOrCyclic(None),
                },
                Cow::Owned(_) => Admission::MalformedOrCyclic(None),
            },
            Err(Ok(bound)) => Admission::MalformedOrCyclic(bound),
            Err(Err(reason)) => Admission::Limited(reason),
        }
    }

    fn finish_phase2_owned(self) -> OwnedAdmission {
        match self.finish_phase2_result() {
            Ok(_) => OwnedAdmission::Admitted,
            Err(Ok(bound)) => OwnedAdmission::MalformedOrCyclic(bound),
            Err(Err(reason)) => OwnedAdmission::Limited(reason),
        }
    }
}

struct DirectoryWalk<'a> {
    bytes: Cow<'a, [u8]>,
    order: ByteOrder,
    big: bool,
    limits: ParseOptions,
    /// Directories already read and charged, with their tables and next pointers.
    parsed: HashMap<u64, (BTreeMap<u16, EntrySpan>, u64)>,
    /// Distinct in-range directories whose examination has started, independent of cache success.
    examined_dirs: HashSet<u64>,
    /// Cached non-Ok outcomes so revisiting an offset in another role does not re-charge budgets.
    failed_dirs: HashMap<u64, FailedDir>,
    value_spans: HashMap<u64, u64>,
    entries: usize,
    end: u64,
}

impl DirectoryWalk<'_> {
    fn offset(&self, at: usize) -> Option<u64> {
        observation_contract! {
            rules: "-";
            collections: "-";
            scope: "one classic TIFF or BigTIFF offset field";
            loss: "offset bytes outside the payload";
            fallback: "return no offset";
            package_loss: "independent";
        }

        if self.big { self.order.read_u64(&self.bytes, at) } else { self.order.read_u32(&self.bytes, at).map(u64::from) }
    }

    fn directory(
        &mut self,
        offset: u64,
        reserve: &mut impl FnMut(u64) -> Result<(), CodecError>,
    ) -> Result<DirOutcome<(BTreeMap<u16, EntrySpan>, u64)>, CodecError> {
        observation_contract! {
            rules: "-";
            collections: "field.declared*5,field.entries*3,field.examined_dirs*2,field.failed_dirs*8,field.parsed*2,field.value_spans*1,type.BTreeMap*2";
            scope: "TIFF directory table and physical value spans, bounded before directory or decoder allocations";
            loss: "malformed directory, incomplete value or pointer, directory cycle, work/byte budget";
            fallback: "do not assess pixels from an incomplete preflight";
            package_loss: "independent";
        }

        if let Some(known) = self.parsed.get(&offset) {
            return Ok(DirOutcome::Ok(known.clone()));
        }
        if let Some(failed) = self.failed_dirs.get(&offset) {
            return Ok(match failed {
                FailedDir::Malformed => DirOutcome::Malformed,
                FailedDir::BranchBound(reason) => DirOutcome::BranchBound(reason.clone()),
            });
        }
        if self.examined_dirs.len() >= self.limits.max_ifds {
            return Ok(DirOutcome::GlobalBound(bound_reason("count")));
        }
        self.examined_dirs.insert(offset);
        match reserve(512) {
            Ok(()) => {}
            Err(CodecError::LimitExceeded(reason)) => return Ok(DirOutcome::GlobalBound(reason)),
            Err(err) => return Err(err),
        }
        let Ok(dir) = directory_entries(&self.bytes, offset, self.order, self.big, self.limits.max_entries) else {
            self.failed_dirs.insert(offset, FailedDir::Malformed);
            return Ok(DirOutcome::Malformed);
        };
        self.entries = self.entries.saturating_add(dir.read());
        if self.entries > self.limits.max_entries_total {
            return Ok(DirOutcome::GlobalBound(bound_reason("entry")));
        }
        if dir.read() >= self.limits.max_entries && dir.declared() > dir.read() as u64 {
            let reason = bound_reason("entry");
            self.failed_dirs.insert(offset, FailedDir::BranchBound(reason.clone()));
            return Ok(DirOutcome::BranchBound(reason));
        }
        if dir.declared() != dir.read() as u64 {
            self.failed_dirs.insert(offset, FailedDir::Malformed);
            return Ok(DirOutcome::Malformed);
        }
        // Bound the indexes here and the directory inventory in the codec. Use actual
        // directory and entry counts, including overlaps, independently of payload size.
        match reserve(160 * dir.declared()) {
            Ok(()) => {}
            Err(CodecError::LimitExceeded(reason)) => return Ok(DirOutcome::GlobalBound(reason)),
            Err(err) => return Err(err),
        }
        let mut tags = BTreeMap::new();
        for pos in dir.positions() {
            let Some(value) = entry_span(&self.bytes, pos, self.order, self.big, 0) else {
                self.failed_dirs.insert(offset, FailedDir::Malformed);
                return Ok(DirOutcome::Malformed);
            };
            if tags.insert(value.tag, value).is_some() {
                self.failed_dirs.insert(offset, FailedDir::Malformed);
                return Ok(DirOutcome::Malformed);
            }
            let held = self.value_spans.entry(value.start).or_default();
            // Alias ranges with the same origin share physical bytes. A wider view
            // extends the reservation by just the bytes not seen at that offset.
            match reserve(value.len.saturating_sub(*held).saturating_mul(8)) {
                Ok(()) => {}
                Err(CodecError::LimitExceeded(reason)) => return Ok(DirOutcome::GlobalBound(reason)),
                Err(err) => return Err(err),
            }
            *held = (*held).max(value.len);
            self.end = self.end.max(value.start.saturating_add(value.len));
        }
        if let Some(extra) = tags.get(&tags::EXTRA_SAMPLES) {
            // The codec describes each page separately and materializes its ExtraSamples.
            // Charge those vectors per page when several pages alias the same value bytes.
            let samples = tags.get(&tags::SAMPLES_PER_PIXEL).and_then(|span| self.uint(*span, 0)).unwrap_or(1).min(u64::from(u16::MAX));
            match reserve(16 * extra.count.min(samples)) {
                Ok(()) => {}
                Err(CodecError::LimitExceeded(reason)) => return Ok(DirOutcome::GlobalBound(reason)),
                Err(err) => return Err(err),
            }
        }
        let table = if self.big { 8 + 20 * dir.declared() } else { 2 + 12 * dir.declared() };
        let Some(next_at) = offset.checked_add(table) else {
            self.failed_dirs.insert(offset, FailedDir::Malformed);
            return Ok(DirOutcome::Malformed);
        };
        let Some(next) = usize::try_from(next_at).ok().and_then(|at| self.offset(at)) else {
            self.failed_dirs.insert(offset, FailedDir::Malformed);
            return Ok(DirOutcome::Malformed);
        };
        self.end = self.end.max(next_at.saturating_add(if self.big { 8 } else { 4 }));
        self.parsed.insert(offset, (tags.clone(), next));
        Ok(DirOutcome::Ok((tags, next)))
    }

    fn record_image_data(
        &mut self,
        tags: &BTreeMap<u16, EntrySpan>,
        reserve: &mut impl FnMut(u64) -> Result<(), CodecError>,
    ) -> Result<(), CodecError> {
        observation_contract! {
            rules: "-";
            collections: "type.BTreeMap*1";
            scope: "ranges named by the directory’s checked offset and length tables";
            loss: "work budget or unreadable range";
            fallback: "preserve decoder handling of truncated image data";
            package_loss: "independent";
        }

        for (offsets, sizes) in [
            (tags::STRIP_OFFSETS, tags::STRIP_BYTE_COUNTS),
            (tags::TILE_OFFSETS, tags::TILE_BYTE_COUNTS),
            (tags::JPEG_INTERCHANGE_FORMAT, tags::JPEG_INTERCHANGE_FORMAT_LENGTH),
            (288, 289), // FreeOffsets and FreeByteCounts.
        ] {
            let (Some(offsets), Some(sizes)) = (tags.get(&offsets), tags.get(&sizes)) else { continue };
            let chunks = offsets.count.min(sizes.count);
            reserve(chunks.saturating_mul(8))?;
            for index in 0..chunks {
                if let (Some(start), Some(len)) = (self.uint(*offsets, index), self.uint(*sizes, index))
                    && len > 0
                {
                    // Keep any bytes the decoder may read, including a short last
                    // strip. The codec decides whether that strip is truncated.
                    self.end = self.end.max(start.saturating_add(len));
                }
            }
        }
        Ok(())
    }

    /// The directories a directory points at, each with whether it is read as a chain (SubIFD) or as a
    /// single directory (Exif, GPS, Interop). Preserves any decoded prefix even if a later child tag
    /// is malformed or exceeds the reservation budget.
    fn children(
        &mut self,
        tags: &BTreeMap<u16, EntrySpan>,
        reserve: &mut impl FnMut(u64) -> Result<(), CodecError>,
    ) -> Result<(Vec<(u64, bool)>, ChildrenStatus), CodecError> {
        observation_contract! {
            rules: "-";
            collections: "type.BTreeMap*1,type.Vec*2";
            scope: "SubIFD, Exif, GPS and Interop pointers under directory, depth and work bounds";
            loss: "unreadable child pointer or incomplete child directory";
            fallback: "withhold the complete directory inventory";
            package_loss: "independent";
        }

        let mut out = Vec::new();
        for tag in [tags::SUB_IFDS, tags::EXIF_IFD, tags::GPS_IFD, tags::INTEROP_IFD] {
            let Some(children) = tags.get(&tag) else { continue };
            if tag != tags::SUB_IFDS && children.count != 1 {
                return Ok((out, ChildrenStatus::Malformed));
            }
            match reserve(children.count.saturating_mul(8)) {
                Ok(()) => {}
                Err(CodecError::LimitExceeded(reason)) => return Ok((out, ChildrenStatus::Limited(reason))),
                Err(err) => return Err(err),
            }
            for index in 0..children.count {
                let Some(child) = self.uint(*children, index) else {
                    return Ok((out, ChildrenStatus::Malformed));
                };
                if child != 0 {
                    out.push((child, tag == tags::SUB_IFDS));
                }
            }
        }
        Ok((out, ChildrenStatus::Complete))
    }

    fn uint(&self, span: EntrySpan, index: u64) -> Option<u64> {
        observation_contract! {
            rules: "-";
            collections: "-";
            scope: "one checked unsigned value from a TIFF tag span";
            loss: "unreadable value or incompatible TIFF field type";
            fallback: "return no value";
            package_loss: "independent";
        }

        span_uint(&self.bytes, self.order, span, index)
    }
}

fn span_uint(bytes: &[u8], order: ByteOrder, span: EntrySpan, index: u64) -> Option<u64> {
    let at = usize::try_from(span.start.checked_add(index.checked_mul(span.field_type.size() as u64)?)?).ok()?;
    match span.field_type {
        FieldType::Byte => bytes.get(at).copied().map(u64::from),
        FieldType::Short => order.read_u16(bytes, at).map(u64::from),
        FieldType::Long | FieldType::Ifd => order.read_u32(bytes, at).map(u64::from),
        FieldType::Long8 | FieldType::Ifd8 => order.read_u64(bytes, at),
        _ => None,
    }
}

/// Stored strip or tile dimensions of the selected decode page, including edge tile padding.
pub(crate) fn chunk_dimensions(bytes: &[u8], page: &craft_image_codecs::TiffPage) -> (u64, u64) {
    let w = u64::from(page.width);
    let h = u64::from(page.height);
    let Some((order, big)) = Tiff::sniff(bytes) else { return (w, h) };
    let Ok(dir) = directory_entries(bytes, page.ifd_offset, order, big, ParseOptions::default().max_entries) else { return (w, h) };
    let mut width = w;
    let mut height = h;
    for pos in dir.positions() {
        let Some(span) = entry_span(bytes, pos, order, big, 0) else { continue };
        match span.tag {
            tags::TILE_WIDTH if page.tiled => width = span_uint(bytes, order, span, 0).unwrap_or(w),
            tags::TILE_LENGTH if page.tiled => height = span_uint(bytes, order, span, 0).unwrap_or(h),
            tags::ROWS_PER_STRIP if !page.tiled => height = span_uint(bytes, order, span, 0).unwrap_or(h).min(h),
            _ => {}
        }
    }
    (width, height)
}

/// The stored `(offset, length)` ranges of the page's strips or tiles, from its offset and byte-count tables: at
/// most `limit` of them, in order.
pub(crate) fn chunks(bytes: &[u8], page: &craft_image_codecs::TiffPage, limit: usize) -> Vec<(usize, usize)> {
    observation_contract! {
        rules: "-";
        collections: "type.Vec*4";
        scope: "the selected TIFF directory's offset and byte-count tables";
        loss: "unreadable directory or table";
        fallback: "return no ranges";
        package_loss: "independent";
    }

    let Some((order, big)) = Tiff::sniff(bytes) else { return Vec::new() };
    let Ok(dir) = directory_entries(bytes, page.ifd_offset, order, big, ParseOptions::default().max_entries) else { return Vec::new() };
    let (offsets_tag, counts_tag) =
        if page.tiled { (tags::TILE_OFFSETS, tags::TILE_BYTE_COUNTS) } else { (tags::STRIP_OFFSETS, tags::STRIP_BYTE_COUNTS) };
    let (mut offsets, mut counts) = (None, None);
    for pos in dir.positions() {
        let Some(span) = entry_span(bytes, pos, order, big, 0) else { continue };
        if span.tag == offsets_tag {
            offsets = Some(span);
        } else if span.tag == counts_tag {
            counts = Some(span);
        }
    }
    let (Some(offsets), Some(counts)) = (offsets, counts) else { return Vec::new() };
    (0..offsets.count.min(counts.count).min(limit as u64))
        .filter_map(|index| {
            let start = usize::try_from(span_uint(bytes, order, offsets, index)?).ok()?;
            Some((start, usize::try_from(span_uint(bytes, order, counts, index)?).ok()?))
        })
        .collect()
}

/// The selected page's `JPEGTables` tag (347, TIFF Technical Note #2) value slice, when present as
/// a `BYTE` or `UNDEFINED` entry of at least two bytes inside `bytes` (the exact form `tiff` 0.11
/// accepts and prepends to each `ModernJPEG` strip or tile).
pub(crate) fn jpeg_tables<'a>(bytes: &'a [u8], page: &craft_image_codecs::TiffPage) -> Option<&'a [u8]> {
    let (order, big) = Tiff::sniff(bytes)?;
    let dir = directory_entries(bytes, page.ifd_offset, order, big, ParseOptions::default().max_entries).ok()?;
    for pos in dir.positions() {
        let Some(span) = entry_span(bytes, pos, order, big, 0) else { continue };
        if span.tag == 347 {
            if !matches!(span.field_type, FieldType::Byte | FieldType::Undefined) || span.len < 2 {
                return None;
            }
            let start = usize::try_from(span.start).ok()?;
            let end = start.checked_add(usize::try_from(span.len).ok()?)?;
            return bytes.get(start..end);
        }
    }
    None
}

/// Bytes one band-decoder worker holds while it opens the selected page, beyond its scratch
/// buffers. The codec builds a `tiff` decoder per worker (`bands.rs` `decode_bands`, through
/// `Prepared::open`), and that decoder re-reads the directory:
/// - the whole directory as a `BTreeMap` of entries, kept for the decoder's lifetime
///   (`Decoder::read_ifd`, about 64 bytes per entry with node overhead);
/// - every multi-valued tag it interprets as a `Vec<Value>` of 32-byte values that is then
///   narrowed into a vector of the final type (`Value::into_*_vec`), so the strip or tile offset
///   and byte-count tables peak at 8 + (32 + 8) bytes per chunk once both are read, and the other
///   lists at 32 + 8 bytes per value (`Image::from_reader`);
/// - a fixed reader, cycle-tracking maps and one-entry vectors.
pub(crate) fn worker_open_bytes(bytes: &[u8], page: &craft_image_codecs::TiffPage) -> u64 {
    observation_contract! {
        rules: "-";
        collections: "field.declared*1";
        scope: "the selected TIFF directory's entry table and value counts";
        loss: "unreadable directory";
        fallback: "charge only the fixed decoder state";
        package_loss: "independent";
    }

    const VALUE: u64 = 32;
    let fixed = 4096;
    let Some((order, big)) = Tiff::sniff(bytes) else { return fixed };
    let Ok(dir) = directory_entries(bytes, page.ifd_offset, order, big, ParseOptions::default().max_entries) else { return fixed };
    let mut total = fixed.saturating_add(dir.declared().min(1 << 20).saturating_mul(64));
    for pos in dir.positions() {
        let Some(span) = entry_span(bytes, pos, order, big, 0) else { continue };
        let values = span.count;
        total = total.saturating_add(match span.tag {
            // Offsets are retained while the byte counts expand.
            tags::STRIP_OFFSETS | tags::TILE_OFFSETS => values.saturating_mul(8 + VALUE + 8),
            // BitsPerSample, ExtraSamples, SampleFormat, JPEGTables, ChromaSubsampling.
            258 | 338 | 339 | 347 | 530 if values > 1 => values.saturating_mul(VALUE + 8),
            _ => 0,
        });
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Finding 2 (exact two-directory allowance shape): a directory that hits its per-directory
    /// entry cap counts against `max_ifds`, so a third distinct table beyond the allowance cannot
    /// be examined or change `Limited` into `MalformedOrCyclic`.
    #[test]
    fn directory_count_charges_entry_capped_directory_under_two_directory_allowance() {
        // Layout:
        // D0 at 8:   2 entries (SubIFD count=2 -> out-of-line [D1, D2], plus one dummy tag)
        // D1 at 38:  5 entries (exceeds max_entries=4 -> per-directory BranchBound)
        // D2 at 104: 2 entries (duplicate tag 40000 -> Malformed if examined)
        // SubIFD array at 134: [D1, D2]
        let d0_off = 8u32;
        let d1_off = d0_off + 2 + 2 * 12 + 4; // 38
        let d2_off = d1_off + 2 + 5 * 12 + 4; // 104
        let sub_arr_off = d2_off + 2 + 2 * 12 + 4; // 134

        let build = |duplicate_in_third: bool| {
            let mut bytes = b"II*\0\x08\0\0\0".to_vec();
            let push_dir = |buf: &mut Vec<u8>, entries: &[(u16, u16, u32, u32)]| {
                buf.extend((entries.len() as u16).to_le_bytes());
                for &(tag, ty, count, val) in entries {
                    buf.extend(tag.to_le_bytes());
                    buf.extend(ty.to_le_bytes());
                    buf.extend(count.to_le_bytes());
                    buf.extend(val.to_le_bytes());
                }
                buf.extend(0u32.to_le_bytes());
            };
            push_dir(&mut bytes, &[(330, 4, 2, sub_arr_off), (40001, 4, 1, 0)]);
            assert_eq!(bytes.len() as u32, d1_off);
            push_dir(&mut bytes, &[(40010, 4, 1, 0), (40011, 4, 1, 1), (40012, 4, 1, 2), (40013, 4, 1, 3), (40014, 4, 1, 4)]);
            assert_eq!(bytes.len() as u32, d2_off);
            let third_tag2 = if duplicate_in_third { 40000 } else { 40002 };
            push_dir(&mut bytes, &[(40000, 4, 1, 1), (third_tag2, 4, 1, 2)]);
            assert_eq!(bytes.len() as u32, sub_arr_off);
            bytes.extend(d1_off.to_le_bytes());
            bytes.extend(d2_off.to_le_bytes());
            bytes
        };

        fn run(bytes: &[u8], max_ifds: usize) -> Admission<'_> {
            let limits = ParseOptions { max_ifds, max_entries: 4, ..ParseOptions::default() };
            let mut state = init_walk(bytes, limits).unwrap();
            let mut reserve = |_: u64| Ok(());
            state.run_phase1(&mut reserve, false).unwrap();
            state.finish_phase2()
        }

        // Under a 2-directory allowance, D0 + entry-capped D1 exhaust `max_ifds`; D2 must stay
        // unexamined whether or not it carries a duplicate tag.
        let malformed_third = build(true);
        let clean_third = build(false);
        assert!(matches!(run(&malformed_third, 2), Admission::Limited(_)));
        assert!(matches!(run(&clean_third, 2), Admission::Limited(_)));
        // Under a 3-directory allowance, D2 IS within budget and its duplicate tag grades MalformedOrCyclic.
        assert!(matches!(run(&malformed_third, 3), Admission::MalformedOrCyclic(Some(_))));
        assert!(matches!(run(&clean_third, 3), Admission::Limited(_)));
    }

    /// Build a classic little-endian TIFF from `(subifds, exif, next, duplicate_tag)`.
    fn build_test_graph(nodes: &[(Vec<usize>, Option<usize>, Option<usize>, bool)]) -> Vec<u8> {
        let mut offsets = Vec::with_capacity(nodes.len());
        let mut cursor = 8u32;
        for (subs, exif, _, dup) in nodes {
            offsets.push(cursor);
            let count = 1u32 + u32::from(*dup) + u32::from(!subs.is_empty()) + u32::from(exif.is_some());
            cursor += 2 + count * 12 + 4;
        }
        let mut sub_arrays = Vec::with_capacity(nodes.len());
        for (subs, _, _, _) in nodes {
            if subs.len() > 1 {
                sub_arrays.push(Some(cursor));
                cursor += (subs.len() as u32) * 4;
            } else {
                sub_arrays.push(None);
            }
        }
        let mut bytes = b"II*\0\x08\0\0\0".to_vec();
        for (idx, (subs, exif, next, dup)) in nodes.iter().enumerate() {
            let mut entries: Vec<(u16, u16, u32, u32)> = Vec::new();
            if !subs.is_empty() {
                let val = if subs.len() == 1 { offsets[subs[0]] } else { sub_arrays[idx].unwrap() };
                entries.push((tags::SUB_IFDS, 4, subs.len() as u32, val));
            }
            if let Some(ex) = *exif {
                entries.push((tags::EXIF_IFD, 4, 1, offsets[ex]));
            }
            entries.push((40000, 4, 1, idx as u32));
            if *dup {
                entries.push((40000, 4, 1, idx as u32 + 1));
            }
            entries.sort_by_key(|e| e.0);
            bytes.extend((entries.len() as u16).to_le_bytes());
            for (tag, ty, cnt, val) in entries {
                bytes.extend(tag.to_le_bytes());
                bytes.extend(ty.to_le_bytes());
                bytes.extend(cnt.to_le_bytes());
                bytes.extend(val.to_le_bytes());
            }
            bytes.extend(next.map_or(0u32, |n| offsets[n]).to_le_bytes());
        }
        for (subs, _, _, _) in nodes {
            if subs.len() > 1 {
                for &child in subs {
                    bytes.extend(offsets[child].to_le_bytes());
                }
            }
        }
        assert_eq!(bytes.len() as u32, cursor);
        bytes
    }

    /// Round-2 Item 1 (Astra's Exif-to-SubIFD graph under global stops): when a decoded SubIFD
    /// pointer establishes a chain role for an already-examined Exif directory, its cached `next`
    /// edge must be installed immediately so a subsequent global stop (directory count or byte
    /// reservation) on an independent sibling cannot drop the established cycle in either sibling
    /// order — while an unexamined malformed sibling still stays outside the allowance.
    #[test]
    fn cached_chain_role_installs_edge_before_global_stop_in_both_sibling_orders() {
        // Astra's exact Exif/SubIFD graph:
        //   0 = D0: SubIFD [B1], Exif X
        //   1 = X:  next -> D0 (when cyclic) or None (acyclic control)
        //   2..=11 = B1..B10 (chain of SubIFDs); B10 has SubIFD [X, B11] or [B11, X]
        //   12 = B11: independent sibling (duplicate tag in acyclic control to prove it stays unexamined)
        let build_astra_graph = |x_first: bool, cyclic: bool, b11_malformed: bool| -> Vec<u8> {
            let mut nodes = vec![(vec![2], Some(1), None, false), (vec![], None, cyclic.then_some(0), false)];
            for step in 0..10 {
                let subs = if step < 9 {
                    vec![3 + step]
                } else if x_first {
                    vec![1, 12]
                } else {
                    vec![12, 1]
                };
                nodes.push((subs, None, None, false));
            }
            nodes.push((vec![], None, None, b11_malformed));
            build_test_graph(&nodes)
        };

        // Measure the exact byte reservation right before B11's examination begins (12 tables cached).
        let probe_bytes = build_astra_graph(false, false, false);
        let mut reservations = Vec::new();
        {
            let limits = ParseOptions { max_depth: 11, max_ifds: 12, ..ParseOptions::default() };
            let mut state = init_walk(&probe_bytes, limits).unwrap();
            let mut reserve = |cost: u64| {
                reservations.push(cost);
                Ok(())
            };
            state.run_phase1(&mut reserve, false).unwrap();
            assert_eq!(state.walk.parsed.len(), 12);
            assert!(matches!(state.finish_phase2(), Admission::Limited(_)));
        }
        let exact_12_tables_budget: u64 = reservations.iter().sum();

        fn run_count(bytes: &[u8]) -> (usize, Admission<'_>) {
            let limits = ParseOptions { max_depth: 11, max_ifds: 12, ..ParseOptions::default() };
            let mut state = init_walk(bytes, limits).unwrap();
            let mut reserve = |_: u64| Ok(());
            state.run_phase1(&mut reserve, false).unwrap();
            let cached = state.walk.parsed.len();
            (cached, state.finish_phase2())
        }
        fn run_bytes(bytes: &[u8], budget: u64) -> (usize, Admission<'_>) {
            let limits = ParseOptions { max_depth: 11, ..ParseOptions::default() };
            let mut state = init_walk(bytes, limits).unwrap();
            let mut rem = budget;
            let mut reserve = |cost: u64| {
                if cost > rem {
                    return Err(CodecError::LimitExceeded("alternate image decode budget".into()));
                }
                rem -= cost;
                Ok(())
            };
            state.run_phase1(&mut reserve, false).unwrap();
            let cached = state.walk.parsed.len();
            (cached, state.finish_phase2())
        }

        for x_first in [false, true] {
            let cyclic = build_astra_graph(x_first, true, false);
            let acyclic_malformed_sibling = build_astra_graph(x_first, false, true);

            let (cached, outcome) = run_count(&cyclic);
            assert_eq!(cached, 12, "x_first={x_first}");
            assert!(
                matches!(outcome, Admission::MalformedOrCyclic(Some(ref r)) if r.contains("TIFF directory count bound")),
                "count stop cyclic x_first={x_first}"
            );
            let (cached, outcome) = run_count(&acyclic_malformed_sibling);
            assert_eq!(cached, 12, "x_first={x_first}");
            assert!(
                matches!(outcome, Admission::Limited(ref r) if r.contains("TIFF directory count bound")),
                "count stop acyclic x_first={x_first}: B11 must stay unexamined"
            );

            let (cached, outcome) = run_bytes(&cyclic, exact_12_tables_budget);
            assert_eq!(cached, 12, "x_first={x_first}");
            assert!(
                matches!(outcome, Admission::MalformedOrCyclic(Some(ref r)) if r.contains("alternate image decode budget")),
                "byte stop cyclic x_first={x_first}"
            );
            let (cached, outcome) = run_bytes(&acyclic_malformed_sibling, exact_12_tables_budget);
            assert_eq!(cached, 12, "x_first={x_first}");
            assert!(
                matches!(outcome, Admission::Limited(ref r) if r.contains("alternate image decode budget")),
                "byte stop acyclic x_first={x_first}: B11 must stay unexamined"
            );
        }
    }

    /// Reversed discovery order: a SubIFD pointer to X is decoded (from A at depth 1) BEFORE X is
    /// examined as Exif (depth 1), and sibling B hits `max_ifds = 3` before `(X, true, 2)` is popped.
    #[test]
    fn cached_chain_role_installs_edge_in_reversed_discovery_order() {
        for x_first in [false, true] {
            let subs_a = if x_first { vec![2, 3] } else { vec![3, 2] };
            // 0 = D0 (SubIFD A, Exif X), 1 = A (SubIFD [X, B] or [B, X]), 2 = X (next D0), 3 = B
            let cyclic = build_test_graph(&[
                (vec![1], Some(2), None, false),
                (subs_a.clone(), None, None, false),
                (vec![], None, Some(0), false),
                (vec![], None, None, false),
            ]);
            let acyclic = build_test_graph(&[
                (vec![1], Some(2), None, false),
                (subs_a, None, None, false),
                (vec![], None, None, false),
                (vec![], None, None, true),
            ]);
            for (is_cyclic, bytes) in [(true, &cyclic), (false, &acyclic)] {
                let limits = ParseOptions { max_ifds: 3, ..ParseOptions::default() };
                let mut state = init_walk(bytes, limits).unwrap();
                let mut reserve = |_: u64| Ok(());
                state.run_phase1(&mut reserve, false).unwrap();
                let outcome = state.finish_phase2();
                if is_cyclic {
                    assert!(
                        matches!(outcome, Admission::MalformedOrCyclic(Some(ref r)) if r.contains("TIFF directory count bound")),
                        "reversed discovery cyclic x_first={x_first}"
                    );
                } else {
                    assert!(
                        matches!(outcome, Admission::Limited(ref r) if r.contains("TIFF directory count bound")),
                        "reversed discovery acyclic x_first={x_first}"
                    );
                }
            }
        }
    }

    /// M3 regression: pausing a small TIFF read into a large reusable scratch buffer must copy
    /// only the live TIFF slice into the `PausedWalk` and leave the scratch buffer intact for reuse.
    #[test]
    fn paused_walk_copies_only_live_slice_without_retaining_scratch_capacity() {
        let mut scratch = Vec::with_capacity(4 * 1024 * 1024);
        scratch.resize(4 * 1024 * 1024, b'?');
        let orig_cap = scratch.capacity();
        scratch.clear();

        // 74-byte classic LE TIFF with D0 -> SubIFD=[D1 (truncated/malformed), D2 (valid)].
        let d0_off = 8u32;
        let d1_off = d0_off + 2 + 2 * 12 + 4;
        let d2_off = d1_off + 10;
        let sub_arr_off = d2_off + 2 + 12 + 4;
        scratch.extend_from_slice(b"II*\0\x08\0\0\0");
        scratch.extend(2u16.to_le_bytes());
        scratch.extend(330u16.to_le_bytes());
        scratch.extend(4u16.to_le_bytes());
        scratch.extend(2u32.to_le_bytes());
        scratch.extend(sub_arr_off.to_le_bytes());
        scratch.extend(40001u16.to_le_bytes());
        scratch.extend(4u16.to_le_bytes());
        scratch.extend(1u32.to_le_bytes());
        scratch.extend(0u32.to_le_bytes());
        scratch.extend(0u32.to_le_bytes());
        scratch.extend(5u16.to_le_bytes());
        scratch.extend([0u8; 8]);
        scratch.extend(1u16.to_le_bytes());
        scratch.extend(40002u16.to_le_bytes());
        scratch.extend(4u16.to_le_bytes());
        scratch.extend(1u32.to_le_bytes());
        scratch.extend(0u32.to_le_bytes());
        scratch.extend(0u32.to_le_bytes());
        scratch.extend(d1_off.to_le_bytes());
        scratch.extend(d2_off.to_le_bytes());
        assert_eq!(scratch.len(), 74);

        let mut reserve = |_: u64| Ok(());
        let step = start(&scratch, &mut reserve).unwrap();
        let AdmissionStep::Paused(paused) = step else {
            panic!("expected paused TIFF walk");
        };
        assert_eq!(scratch.capacity(), orig_cap, "scratch buffer must remain reusable");
        let Cow::Owned(ref owned) = paused.walk.bytes else {
            panic!("paused walk must own its compact slice");
        };
        assert_eq!(owned.len(), 74);
        assert!(owned.capacity() <= 256, "paused walk retained oversized capacity: {}", owned.capacity());
        assert!(matches!(paused.resume(&mut reserve).unwrap(), OwnedAdmission::MalformedOrCyclic(None)));
    }
}
