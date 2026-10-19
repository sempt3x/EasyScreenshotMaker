//! Layer stacking: how the selected layers move within the z-order.
//!
//! Orders are lists of shape ids from bottom to top (the document's shape
//! order). The background image is not part of them, so nothing can ever
//! move below it.

use super::shape::ShapeId;

/// A change of the selected layers' stacking position.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayerMove {
    /// One step up, past the next unselected layer (Ctrl+]).
    Forward,
    /// One step down (Ctrl+[).
    Backward,
    /// To the top (Ctrl+Shift+]).
    ToFront,
    /// To the bottom, just above the background (Ctrl+Shift+[).
    ToBack,
    /// Into gap `n` of the order: between the `n`-th and `n+1`-th layer
    /// counted from the bottom (0 = bottom, `len` = top). Drag & drop.
    ToGap(usize),
}

/// The order after moving the `selected` layers of `order`; selected
/// layers keep their relative order. `None` if nothing changes.
pub fn reorder(
    order: &[ShapeId],
    selected: &[ShapeId],
    movement: LayerMove,
) -> Option<Vec<ShapeId>> {
    let is_selected = |id: &ShapeId| selected.contains(id);
    if !order.iter().any(is_selected) {
        return None;
    }
    let mut result = order.to_vec();
    match movement {
        // Each selected layer swaps with an unselected neighbor; going
        // against the direction of movement moves a block as a whole.
        LayerMove::Forward => {
            for i in (0..result.len().saturating_sub(1)).rev() {
                if is_selected(&result[i]) && !is_selected(&result[i + 1]) {
                    result.swap(i, i + 1);
                }
            }
        }
        LayerMove::Backward => {
            for i in 1..result.len() {
                if is_selected(&result[i]) && !is_selected(&result[i - 1]) {
                    result.swap(i - 1, i);
                }
            }
        }
        LayerMove::ToFront => result = place(order, &is_selected, usize::MAX),
        LayerMove::ToBack => result = place(order, &is_selected, 0),
        LayerMove::ToGap(gap) => {
            // Unselected layers below the gap stay below the moved block.
            let below = order[..gap.min(order.len())]
                .iter()
                .filter(|id| !is_selected(id))
                .count();
            result = place(order, &is_selected, below);
        }
    }
    (result != order).then_some(result)
}

/// The unselected layers with the selected block inserted after the first
/// `below` of them.
fn place(order: &[ShapeId], is_selected: &impl Fn(&ShapeId) -> bool, below: usize) -> Vec<ShapeId> {
    let (block, mut rest): (Vec<ShapeId>, Vec<ShapeId>) =
        order.iter().partition(|id| is_selected(id));
    let at = below.min(rest.len());
    rest.splice(at..at, block);
    rest
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(list: &[u64]) -> Vec<ShapeId> {
        list.iter().map(|&i| ShapeId(i)).collect()
    }

    fn run(order: &[u64], selected: &[u64], movement: LayerMove) -> Option<Vec<u64>> {
        reorder(&ids(order), &ids(selected), movement).map(|o| o.iter().map(|id| id.0).collect())
    }

    #[test]
    fn single_layer_moves_one_step_and_stops_at_the_ends() {
        let order = [1, 2, 3, 4];
        assert_eq!(
            run(&order, &[2], LayerMove::Forward),
            Some(vec![1, 3, 2, 4])
        );
        assert_eq!(
            run(&order, &[2], LayerMove::Backward),
            Some(vec![2, 1, 3, 4])
        );
        assert_eq!(
            run(&order, &[4], LayerMove::Forward),
            None,
            "already on top"
        );
        assert_eq!(
            run(&order, &[1], LayerMove::Backward),
            None,
            "already at the bottom"
        );
        assert_eq!(
            run(&order, &[2], LayerMove::ToFront),
            Some(vec![1, 3, 4, 2])
        );
        assert_eq!(run(&order, &[3], LayerMove::ToBack), Some(vec![3, 1, 2, 4]));
        assert_eq!(run(&order, &[1], LayerMove::ToBack), None);
        assert_eq!(
            run(&order, &[], LayerMove::ToFront),
            None,
            "nothing selected"
        );
        assert_eq!(run(&order, &[9], LayerMove::ToFront), None, "unknown id");
    }

    #[test]
    fn multi_selection_moves_as_block_keeping_relative_order() {
        let order = [1, 2, 3, 4, 5];
        // Adjacent block.
        assert_eq!(
            run(&order, &[2, 3], LayerMove::Forward),
            Some(vec![1, 4, 2, 3, 5])
        );
        assert_eq!(
            run(&order, &[3, 4], LayerMove::Backward),
            Some(vec![1, 3, 4, 2, 5])
        );
        // Separate layers each move one step.
        assert_eq!(
            run(&order, &[1, 3], LayerMove::Forward),
            Some(vec![2, 1, 4, 3, 5])
        );
        // A block already on top does not move; one below it is blocked by it.
        assert_eq!(run(&order, &[4, 5], LayerMove::Forward), None);
        // Front/back gather the selection, in its stacking order.
        assert_eq!(
            run(&order, &[4, 1, 3], LayerMove::ToFront),
            Some(vec![2, 5, 1, 3, 4])
        );
        assert_eq!(
            run(&order, &[5, 2], LayerMove::ToBack),
            Some(vec![2, 5, 1, 3, 4])
        );
    }

    #[test]
    fn drop_into_gap() {
        let order = [1, 2, 3, 4, 5];
        // Drop 1 between 3 and 4 (gap 3).
        assert_eq!(
            run(&order, &[1], LayerMove::ToGap(3)),
            Some(vec![2, 3, 1, 4, 5])
        );
        // Drop 5 at the bottom, above the background.
        assert_eq!(
            run(&order, &[5], LayerMove::ToGap(0)),
            Some(vec![5, 1, 2, 3, 4])
        );
        // Gap past the end = top.
        assert_eq!(
            run(&order, &[2], LayerMove::ToGap(99)),
            Some(vec![1, 3, 4, 5, 2])
        );
        // Gaps next to the dragged layer itself change nothing.
        assert_eq!(run(&order, &[3], LayerMove::ToGap(2)), None);
        assert_eq!(run(&order, &[3], LayerMove::ToGap(3)), None);
        // A scattered selection lands together.
        assert_eq!(
            run(&order, &[1, 4], LayerMove::ToGap(3)),
            Some(vec![2, 3, 1, 4, 5])
        );
    }
}
