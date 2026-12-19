use super::{Arc, Deserialize, Paragraph, Serialize, Table};

/// A block in a story. (Blocks are always behind an `Arc`, so the size difference is fine.)
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Block {
    Para(Paragraph),
    Table(Table),
}

impl Block {
    pub fn as_para(&self) -> Option<&Paragraph> {
        match self {
            Block::Para(p) => Some(p),
            Block::Table(_) => None,
        }
    }
    pub fn as_table(&self) -> Option<&Table> {
        match self {
            Block::Table(t) => Some(t),
            Block::Para(_) => None,
        }
    }
}

pub type Blocks = Vec<Arc<Block>>;

/// Text boxes inside text boxes count (and show) this many levels deep.
pub const MAX_TEXT_BOX_DEPTH: usize = 4;

/// Bounds the work of expanding text boxes inside text boxes (layout, walks, saving), whatever a
/// document says: a box isn't expanded inside itself, nesting stops at [`MAX_TEXT_BOX_DEPTH`], and
/// an outermost box expands at most [`BoxBudget::MAX_NESTED`] boxes inside it. (A box whose
/// shapes all show that same box, or chains of boxes each showing the next many times, would
/// otherwise grow exponentially.) Outermost boxes aren't capped: their number is the document's
/// (or its pages', for headers), so the work stays linear and no box is left blank for budget.
/// A layout that only measures ([`BoxBudget::start_measuring`]) gives the boxes it counted back
/// when it is done ([`BoxBudget::restore`]), so the layout kept can show them all; the expanding
/// it did stays counted as work, never given back. Measuring stops at
/// [`BoxBudget::MAX_NESTED_WORK`], which bounds the work of measuring inside an outermost box
/// however many times it is measured. The layout kept goes on to [`BoxBudget::MAX_KEPT_WORK`],
/// far past where measuring stops: so whether it shows a box doesn't depend on how much measuring
/// went before, while the work inside an outermost box stays bounded whatever the document (a
/// turned table cell laid out again in place of its first layout, at each level of nested
/// tables, is the only way the layout kept expands a box twice).
#[derive(Debug, Default, Clone)]
pub struct BoxBudget {
    open: Vec<u32>,
    nested: usize,
    total: usize,
    /// Boxes expanded inside the outermost box, by layouts that only measure too: never given back.
    work: usize,
    /// Layouts that only measure under way.
    measuring: usize,
}

impl BoxBudget {
    /// Boxes expanded inside one outermost box.
    pub const MAX_NESTED: usize = 64;
    /// Boxes expanded inside one outermost box, counting layouts that only measure, past which
    /// those layouts expand no more: a few layouts of each of [`BoxBudget::MAX_NESTED`] boxes (a
    /// turned table cell is measured for its column and its row before it is laid out).
    pub const MAX_NESTED_WORK: usize = 8 * Self::MAX_NESTED;
    /// Boxes expanded inside one outermost box, by any layout, past which no more are: well past
    /// [`BoxBudget::MAX_NESTED_WORK`] (where measuring stops) and the [`BoxBudget::MAX_NESTED`]
    /// the layout kept shows, so only the layout kept, laying the same boxes out again many times,
    /// gets there.
    pub const MAX_KEPT_WORK: usize = 8 * Self::MAX_NESTED_WORK;

    /// Start expanding text box story `id`; false if it mustn't be (pair a true with `leave`).
    pub fn enter(&mut self, id: u32) -> bool {
        if self.open.contains(&id) || self.open.len() >= MAX_TEXT_BOX_DEPTH {
            return false;
        }
        if self.open.is_empty() {
            (self.nested, self.work) = (0, 0);
        } else if self.nested >= Self::MAX_NESTED || self.work >= if self.measuring > 0 { Self::MAX_NESTED_WORK } else { Self::MAX_KEPT_WORK } {
            return false;
        } else {
            self.nested += 1;
            self.work += 1;
        }
        self.total += 1;
        self.open.push(id);
        true
    }

    /// Done expanding the box last entered.
    pub fn leave(&mut self) {
        self.open.pop();
    }

    /// Whether a text box is being expanded now.
    pub fn inside(&self) -> bool {
        !self.open.is_empty()
    }

    /// Boxes expanded so far.
    pub fn total(&self) -> usize {
        self.total
    }

    /// Start a layout that only measures: the budget as it is now, to go back to with
    /// [`BoxBudget::restore`] when it is done.
    pub fn start_measuring(&mut self) -> BoxBudget {
        let now = self.clone();
        self.measuring += 1;
        now
    }

    /// Go back to `then` (an earlier copy of the budget): the boxes counted and open, and the
    /// layouts measuring, are as they were then. The work done stays counted.
    pub fn restore(&mut self, then: BoxBudget) {
        let work = self.work;
        *self = then;
        self.work = work;
    }

    /// What decides which boxes [`BoxBudget::enter`] lets in from here: the boxes open, and inside
    /// an outermost box the boxes counted in it and, while measuring or once the layout kept has
    /// done that much, the work done in it (nothing outside boxes).
    pub fn admission(&self) -> (Vec<u32>, usize, Option<usize>) {
        if self.open.is_empty() {
            (Vec::new(), 0, None)
        } else {
            (self.open.clone(), self.nested, Some(self.work).filter(|w| self.measuring > 0 || *w >= Self::MAX_NESTED_WORK))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::BoxBudget;

    /// Expand `n` boxes inside the open outermost box; how many it lets in.
    fn expand(budget: &mut BoxBudget, n: usize) -> usize {
        (0..n)
            .filter(|k| {
                let entered = budget.enter(2 + *k as u32);
                if entered {
                    budget.leave();
                }
                entered
            })
            .count()
    }

    #[test]
    fn measuring_gives_boxes_back_but_not_the_work() {
        let mut budget = BoxBudget::default();
        assert!(budget.enter(1));
        let mut shown = 0;
        for _ in 0..BoxBudget::MAX_NESTED_WORK {
            let then = budget.start_measuring();
            shown = expand(&mut budget, BoxBudget::MAX_NESTED);
            budget.restore(then);
            if shown == 0 {
                break;
            }
        }
        assert_eq!(shown, 0, "the work allowance runs out however often the counts are given back");
        // The layout kept still shows its boxes: only measuring is refused for the work.
        assert_eq!(expand(&mut budget, BoxBudget::MAX_NESTED + 1), BoxBudget::MAX_NESTED);
        budget.leave();
        // A new outermost box has its own allowance.
        assert!(budget.enter(1));
        let then = budget.start_measuring();
        assert_eq!(expand(&mut budget, BoxBudget::MAX_NESTED + 1), BoxBudget::MAX_NESTED);
        budget.restore(then);
    }

    #[test]
    fn the_layout_kept_laying_boxes_out_again_stops_at_its_own_allowance() {
        let mut budget = BoxBudget::default();
        assert!(budget.enter(1));
        // Laid out again from the same budget each time (as a turned cell is in place of its
        // first layout): the boxes shown stay within MAX_NESTED, the work grows.
        let mut rounds = 0;
        loop {
            let then = budget.clone();
            let shown = expand(&mut budget, BoxBudget::MAX_NESTED);
            budget.restore(then);
            if shown == 0 {
                break;
            }
            rounds += 1;
            assert!(rounds <= BoxBudget::MAX_KEPT_WORK, "the work stays bounded");
        }
        assert_eq!(rounds, BoxBudget::MAX_KEPT_WORK / BoxBudget::MAX_NESTED, "it stops at MAX_KEPT_WORK");
    }
}
