//! Review deletes only the mark between adjacent paragraphs. No inline object is
//! inside that gap, so joining needs neither a range deletion nor a control scan.

use std::collections::BTreeMap;
use std::sync::Arc;

use wordcraft_doc::section::SectionProps;
use wordcraft_doc::{Block, Blocks, Paragraph, Path, Pos, StoryRef, para_block};

use crate::{CmdError, Session};

/// One list per affected story or cell container, collected in document order.
#[derive(Default)]
pub struct RemovedMarks(BTreeMap<Path, Vec<usize>>);

impl RemovedMarks {
    pub fn record(&mut self, mut path: Path) {
        // Use the path to block zero as the container key, reusing the path allocation.
        let index = path.last();
        if let Some(i) = path.0.last_mut() {
            *i = 0;
        }
        self.0.entry(path).or_default().push(index);
    }

    pub fn apply(self, s: &mut Session, story: StoryRef, all: bool) -> Result<(), CmdError> {
        // A selection command sets its own caret after resolving both ends of moves.
        let mut ends: Vec<_> = [&mut s.sel.anchor, &mut s.sel.focus].into_iter().filter(|end| all && end.story == story).collect();
        // Children before parents so a table never shifts before its cells are done.
        for (path, mut marks) in self.0.into_iter().rev() {
            let blocks = s.doc.container_mut(story, &path)?;
            let body = story == StoryRef::Body && path.depth() == 0;
            if all {
                trim_end(blocks, &mut marks, path.parent(), &mut ends);
            }
            if !marks.is_empty()
                && let Some(before) = join(blocks, marks, path.parent(), &mut ends, body)
            {
                s.doc.last_section.absorb(&before);
            }
        }
        Ok(())
    }
}

/// Only Accept/Reject All drops whole trailing paragraphs. Count once, keeping
/// at least one paragraph and a final mark after a table as in Document::remove_block.
fn trim_end(blocks: &mut Blocks, marks: &mut Vec<usize>, parent: &[u32], ends: &mut [&mut Pos]) {
    if marks.last().copied() != blocks.len().checked_sub(1) {
        return;
    }
    let mut count = blocks.iter().filter(|b| b.as_para().is_some()).count();
    let old_len = blocks.len();
    while count > 1 && marks.last().copied() == blocks.len().checked_sub(1) {
        let Some(p) = blocks.last().and_then(|b| b.as_para()) else { break };
        if !p.is_empty() || p.section.is_some() {
            break;
        }
        marks.pop();
        blocks.pop();
        count -= 1;
        if blocks.last().is_some_and(|b| b.as_table().is_some()) {
            blocks.push(para_block(Paragraph::new()));
            break;
        }
    }
    for end in ends {
        if end.path.parent() == parent && (blocks.len()..old_len).contains(&end.path.last()) {
            end.path = end.path.with_last(blocks.len() - 1);
            end.off = blocks.last().and_then(|b| b.as_para()).map_or(0, Paragraph::len);
        }
    }
}

/// Fold a chain into its first nonempty paragraph, keeping the last mark and
/// section. Only normalize the completed paragraph, even with alternating formats.
fn join(blocks: &mut Blocks, marks: Vec<usize>, parent: &[u32], ends: &mut [&mut Pos], body: bool) -> Option<Box<SectionProps>> {
    let mut marks = marks.into_iter().peekable();
    let old = std::mem::take(blocks);
    blocks.reserve(old.len());
    let mut input = old.into_iter().enumerate().peekable();
    let mut joining = false;
    let mut inherited: Option<Box<SectionProps>> = None;
    while let Some((i, mut block)) = input.next() {
        let remove = marks.next_if_eq(&i).is_some() && input.peek().is_some_and(|(_, next)| next.as_para().is_some());
        for end in ends.iter_mut() {
            if end.path.0.starts_with(parent)
                && let Some(index) = end.path.0.get_mut(parent.len())
                && *index as usize == i
            {
                *index = (blocks.len() - usize::from(joining)) as u32;
                if joining {
                    end.off = end.off.saturating_add(blocks.last().and_then(|b| b.as_para()).map_or(0, Paragraph::len));
                }
            }
        }
        // A removed body section passes inherited header/footer links to the
        // next section, including across a table or into the final section.
        if body
            && block.as_para().is_some_and(|p| p.section.is_some())
            && let Block::Para(p) = Arc::make_mut(&mut block)
        {
            if let (Some(section), Some(before)) = (&mut p.section, inherited.take()) {
                section.absorb(&before);
            }
            if remove {
                inherited = p.section.take();
            }
        }
        if remove && block.as_para().is_some_and(Paragraph::is_empty) {
            continue;
        }
        if joining
            && let Some(Block::Para(first)) = blocks.last_mut().map(Arc::make_mut)
            && let Block::Para(next) = Arc::make_mut(&mut block)
        {
            first.text.push_str(&next.text);
            first.runs.append(&mut next.runs);
            first.objects.append(&mut next.objects);
            if !remove {
                first.mark = std::mem::take(&mut next.mark);
                first.section = next.section.take();
                first.normalize();
                first.touch();
            }
        } else {
            blocks.push(block);
        }
        joining = remove;
    }
    inherited
}
