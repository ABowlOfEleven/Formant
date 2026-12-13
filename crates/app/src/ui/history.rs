//! Undo and redo of graph edits.

use super::FormantApp;

impl FormantApp {
    /// Commit a settled edit into the undo history (called on a debounce, and
    /// before an undo so an in-progress edit is not lost).
    pub(super) fn commit_edit_if_pending(&mut self) {
        if self.graph != self.undo_baseline {
            self.undo_stack.push(self.undo_baseline.clone());
            if self.undo_stack.len() > 64 {
                self.undo_stack.remove(0);
            }
            self.redo_stack.clear();
            self.undo_baseline = self.graph.clone();
        }
        self.edit_pending_since = None;
    }

    pub(super) fn undo(&mut self) {
        self.commit_edit_if_pending();
        if let Some(prev) = self.undo_stack.pop() {
            self.redo_stack.push(self.graph.clone());
            self.graph = prev.clone();
            self.undo_baseline = prev;
            self.selected = None;
        }
    }

    pub(super) fn redo(&mut self) {
        if let Some(next) = self.redo_stack.pop() {
            self.undo_stack.push(self.graph.clone());
            self.graph = next.clone();
            self.undo_baseline = next;
            self.selected = None;
        }
    }

    /// Make one graph edit its own undo step, apart from the edits before it.
    pub(super) fn graph_step(&mut self, edit: impl FnOnce(&mut Self)) {
        self.commit_edit_if_pending();
        edit(self);
        self.commit_edit_if_pending();
    }
}
