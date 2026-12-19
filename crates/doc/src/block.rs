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
/// A layout that only measures gives the boxes it counted back ([`BoxBudget::restore_counts`]),
/// so the layout kept can show them all; the expanding it did stays counted against
/// [`BoxBudget::MAX_NESTED_WORK`], which bounds the work inside an outermost box however many
/// times it is measured.
#[derive(Debug, Default)]
pub struct BoxBudget {
    open: Vec<u32>,
    nested: usize,
    total: usize,
    /// Boxes expanded inside the outermost box, by layouts that only measure too: never given back.
    work: usize,
}

impl BoxBudget {
    /// Boxes expanded inside one outermost box.
    pub const MAX_NESTED: usize = 64;
    /// Boxes expanded inside one outermost box, counting layouts that only measure: a few
    /// layouts of each of [`BoxBudget::MAX_NESTED`] boxes (a turned table cell is measured for its
    /// column and its row before it is laid out, and laid out again for its row's height).
    pub const MAX_NESTED_WORK: usize = 8 * Self::MAX_NESTED;

    /// Start expanding text box story `id`; false if it mustn't be (pair a true with `leave`).
    pub fn enter(&mut self, id: u32) -> bool {
        if self.open.contains(&id) || self.open.len() >= MAX_TEXT_BOX_DEPTH {
            return false;
        }
        if self.open.is_empty() {
            (self.nested, self.work) = (0, 0);
        } else if self.nested >= Self::MAX_NESTED || self.work >= Self::MAX_NESTED_WORK {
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

    /// The boxes counted so far (inside the outermost box, and in all), to take a layout that
    /// only measures back off the budget with [`BoxBudget::restore_counts`].
    pub fn counts(&self) -> (usize, usize) {
        (self.nested, self.total)
    }

    /// What decides which boxes [`BoxBudget::enter`] lets in from here: the boxes open, and inside
    /// an outermost box the boxes and work counted in it (nothing outside boxes).
    pub fn admission(&self) -> (Vec<u32>, usize, usize) {
        if self.open.is_empty() { (Vec::new(), 0, 0) } else { (self.open.clone(), self.nested, self.work) }
    }

    /// Go back to `counts` ([`BoxBudget::counts`]). The boxes open stay as they are: a layout
    /// leaves every box it enters. The work done stays counted.
    pub fn restore_counts(&mut self, (nested, total): (usize, usize)) {
        (self.nested, self.total) = (nested, total);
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
            let counts = budget.counts();
            shown = expand(&mut budget, BoxBudget::MAX_NESTED);
            budget.restore_counts(counts);
            if shown == 0 {
                break;
            }
        }
        assert_eq!(shown, 0, "the work allowance runs out however often the counts are given back");
        budget.leave();
        // A new outermost box has its own allowance.
        assert!(budget.enter(1));
        assert_eq!(expand(&mut budget, BoxBudget::MAX_NESTED + 1), BoxBudget::MAX_NESTED);
    }
}
