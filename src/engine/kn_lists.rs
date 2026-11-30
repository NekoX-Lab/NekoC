//! KN list-copy graph semantics, independently implemented from official
//! main.bfc86683.js getListDomainFunctions/listCopy (docs/kn-r3-partial.md).
use super::{Cell, List};
use std::rc::Rc;

pub(super) fn copy_items(source: &List) -> Vec<Cell> {
    // Clone the whole graph in one traversal. Cloning each element separately
    // would split references shared between elements or object properties.
    // Finish the snapshot before mutating the target, including self-copy.
    let Cell::List(snapshot) = Cell::List(source.clone()).deep_clone() else {
        unreachable!()
    };
    match Rc::try_unwrap(snapshot) {
        // No root reference escaped the finished deep clone, so reuse its
        // already populated buffer instead of cloning every element again.
        Ok(items) => items.into_inner(),
        // Objects or nested lists can point back to the cloned root. Keep its
        // contents alive, or those back-references would become empty.
        Err(snapshot) => snapshot.borrow().clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn list(value: &Cell) -> &List {
        let Cell::List(list) = value else {
            panic!("expected a list");
        };
        list
    }

    #[test]
    fn copying_shared_cyclic_children_keeps_aliases_and_source_isolation() {
        let child = Rc::new(RefCell::new(vec![Cell::Number(7.0)]));
        child.borrow_mut().push(Cell::List(child.clone()));
        let source = Rc::new(RefCell::new(vec![
            Cell::List(child.clone()),
            Cell::List(child.clone()),
        ]));

        let copied = copy_items(&source);
        let first = list(&copied[0]);
        let second = list(&copied[1]);
        assert!(Rc::ptr_eq(first, second));
        assert!(!Rc::ptr_eq(first, &child));
        assert!(Rc::ptr_eq(first, list(&first.borrow()[1])));
        first.borrow_mut().push(Cell::Number(9.0));
        assert_eq!(second.borrow().len(), 3);
        assert_eq!(child.borrow().len(), 2);

        // Break the two independent child cycles before dropping their roots.
        first.borrow_mut().clear();
        child.borrow_mut().clear();
    }

    #[test]
    fn copying_a_midi_back_reference_preserves_the_snapshot_root_contents() {
        let source = Rc::new(RefCell::new(vec![]));
        source
            .borrow_mut()
            .push(Cell::Midi(Rc::new(Cell::List(source.clone()))));

        let copied = copy_items(&source);
        let Cell::Midi(midi) = &copied[0] else {
            panic!("expected a midi value");
        };
        let root = list(midi.as_ref());
        assert!(!Rc::ptr_eq(root, &source));
        assert_eq!(root.borrow().len(), 1);
        let root_items = root.borrow();
        let Cell::Midi(back) = &root_items[0] else {
            panic!("expected a midi back reference");
        };
        assert!(Rc::ptr_eq(root, list(back.as_ref())));
        drop(root_items);

        // Both graph roots remain populated until their cycles are broken.
        assert_eq!(source.borrow().len(), 1);
        root.borrow_mut().clear();
        source.borrow_mut().clear();
    }
}
