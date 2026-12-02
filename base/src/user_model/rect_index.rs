use crate::expressions::types::Area;

#[cfg(test)]
thread_local! {
    static INTERSECTION_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(super) fn take_intersection_visits() -> usize {
    INTERSECTION_VISITS.with(|visits| visits.replace(0))
}

// Balanced spatial bounds avoid checking every array-owner rectangle per write.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct Rectangle {
    row: i64,
    column: i64,
    bottom: i64,
    right: i64,
}
impl Rectangle {
    pub(super) fn of(a: &Area) -> Self {
        Self {
            row: i64::from(a.row),
            column: i64::from(a.column),
            bottom: i64::from(a.row) + i64::from(a.height),
            right: i64::from(a.column) + i64::from(a.width),
        }
    }
    pub(super) fn contains(self, row: i64, column: i64) -> bool {
        self.row <= row && row < self.bottom && self.column <= column && column < self.right
    }
    pub(super) fn covers(self, other: Self) -> bool {
        self.row <= other.row
            && self.column <= other.column
            && self.bottom >= other.bottom
            && self.right >= other.right
    }
    pub(super) fn intersects(self, other: Self) -> bool {
        self.row < other.bottom
            && other.row < self.bottom
            && self.column < other.right
            && other.column < self.right
    }
    fn union(self, other: Self) -> Self {
        Self {
            row: self.row.min(other.row),
            column: self.column.min(other.column),
            bottom: self.bottom.max(other.bottom),
            right: self.right.max(other.right),
        }
    }
}
pub(super) struct RectangleIndex<T> {
    bounds: Rectangle,
    node: Node<T>,
}
enum Node<T> {
    Branch(Box<RectangleIndex<T>>, Box<RectangleIndex<T>>),
    Leaf(T),
}

impl<T> RectangleIndex<T> {
    pub(super) fn build(mut rectangles: Vec<(Rectangle, T)>) -> Option<Box<Self>> {
        let bounds = rectangles
            .iter()
            .map(|entry| entry.0)
            .reduce(Rectangle::union)?;
        let node = if rectangles.len() == 1 {
            Node::Leaf(rectangles.pop()?.1)
        } else {
            let rows = bounds.bottom - bounds.row >= bounds.right - bounds.column;
            rectangles.sort_unstable_by_key(|(r, _)| {
                if rows {
                    r.row + r.bottom
                } else {
                    r.column + r.right
                }
            });
            let right = rectangles.split_off(rectangles.len() / 2);
            Node::Branch(Self::build(rectangles)?, Self::build(right)?)
        };
        Some(Box::new(Self { bounds, node }))
    }

    pub(super) fn contains(&self, row: i64, column: i64, visits: &mut usize) -> bool {
        *visits += 1;
        self.bounds.contains(row, column)
            && match &self.node {
                Node::Leaf(_) => true,
                Node::Branch(a, b) => {
                    a.contains(row, column, visits) || b.contains(row, column, visits)
                }
            }
    }

    pub(super) fn any_intersection(
        &self,
        area: Rectangle,
        accept: &mut impl FnMut(&T) -> bool,
    ) -> bool {
        #[cfg(test)]
        INTERSECTION_VISITS.with(|visits| visits.set(visits.get() + 1));
        self.bounds.intersects(area)
            && match &self.node {
                Node::Leaf(value) => accept(value),
                Node::Branch(a, b) => {
                    a.any_intersection(area, accept) || b.any_intersection(area, accept)
                }
            }
    }
}
