use std::{borrow::Cow, sync::Arc};

use crate::{
    constants::{LAST_COLUMN, LAST_ROW},
    display::{map_axis, AxisEdit},
    expressions::parser::{
        displace::{displaced_node, Displacement},
        static_analysis::{run_static_analysis_on_node, StaticResult},
        stringify::DisplaceData,
        Node,
    },
    sheet_data::{CseBeforeImage, CseBeforeImages},
    types::{ArrayKind, Cell, FormulaValue},
    Model,
};

use super::interval_survives_move;

pub(super) struct CseAxisEdit {
    pub sheet: u32,
    pub rows: bool,
    pub start: i32,
    pub edit: AxisEdit,
}

type SavedImages = Vec<(u32, Arc<CseBeforeImages>)>;

impl CseAxisEdit {
    fn array_destination(
        &self,
        sheet: u32,
        (row, column): (i32, i32),
        (width, height): (i32, i32),
    ) -> Option<(i32, i32)> {
        if sheet == self.sheet {
            if let AxisEdit::Move { count, delta } = self.edit {
                let (first, size) = if self.rows {
                    (row, height)
                } else {
                    (column, width)
                };
                if !interval_survives_move(
                    first,
                    first + size - 1,
                    self.start,
                    self.start + count - 1,
                    delta,
                ) {
                    return None;
                }
            }
        }
        let (_, new_row, new_column) = map_axis(
            (sheet, row, column),
            self.sheet,
            self.rows,
            self.start,
            self.edit,
        )?;
        let (_, bottom, right) = map_axis(
            (sheet, row + height - 1, column + width - 1),
            self.sheet,
            self.rows,
            self.start,
            self.edit,
        )?;
        (new_row >= 1
            && new_column >= 1
            && bottom <= LAST_ROW
            && right <= LAST_COLUMN
            && (bottom - new_row + 1, right - new_column + 1) == (height, width))
            .then_some((new_row, new_column))
    }

    fn splice(&self, delta: i32) -> DisplaceData {
        if self.rows {
            DisplaceData::Row {
                sheet: self.sheet,
                row: self.start,
                delta,
            }
        } else {
            DisplaceData::Column {
                sheet: self.sheet,
                column: self.start,
                delta,
            }
        }
    }

    fn rewrite<'n>(
        &self,
        sheet: u32,
        from: (i32, i32),
        to: (i32, i32),
        node: &'n Node,
    ) -> Option<Cow<'n, Node>> {
        match self.edit {
            AxisEdit::Insert(count) | AxisEdit::Delete(count) => {
                let deleting = matches!(self.edit, AxisEdit::Delete(_));
                let data = self.splice(if deleting { -count } else { count });
                let new = displaced_node(
                    node,
                    &Displacement {
                        data: &data,
                        from,
                        to,
                    },
                );
                if deleting {
                    // A delete can turn a reference into #REF! or shrink a range.
                    // Hidden formulas have no structural undo entry on the wire.
                    let after = new.as_ref().unwrap_or(node);
                    let inverse = self.splice(count);
                    let restored = displaced_node(
                        after,
                        &Displacement {
                            data: &inverse,
                            from: to,
                            to: from,
                        },
                    );
                    if restored.as_ref().unwrap_or(after) != node {
                        return None;
                    }
                }
                Some(new.map_or(Cow::Borrowed(node), Cow::Owned))
            }
            AxisEdit::Move { count, delta } => {
                let mut formula = Cow::Borrowed(node);
                let mut current = from;
                // Match the per-line reference rewrites made by the live move.
                // The enclosing array is checked only at its final position.
                for offset in 0..count {
                    let line = self.start
                        + if delta > 0 {
                            count - 1 - offset
                        } else {
                            offset
                        };
                    let (_, row, column) = map_axis(
                        (sheet, current.0, current.1),
                        self.sheet,
                        self.rows,
                        line,
                        AxisEdit::Move { count: 1, delta },
                    )?;
                    let next = (row, column);
                    let data = if self.rows {
                        DisplaceData::RowMove {
                            sheet: self.sheet,
                            row: line,
                            delta,
                        }
                    } else {
                        DisplaceData::ColumnMove {
                            sheet: self.sheet,
                            column: line,
                            delta,
                        }
                    };
                    if let Some(new) = displaced_node(
                        &formula,
                        &Displacement {
                            data: &data,
                            from: current,
                            to: next,
                        },
                    ) {
                        formula = Cow::Owned(new);
                    }
                    current = next;
                }
                (current == to).then_some(formula)
            }
        }
    }
}

impl Model<'_> {
    /// Detach the sparse images before moving cells. If the structural edit
    /// fails partway, dropping these images prevents restoring stale history.
    pub(super) fn take_axis_before_images(&mut self) -> SavedImages {
        self.workbook
            .worksheets
            .iter_mut()
            .enumerate()
            .filter_map(|(sheet, ws)| {
                ws.sheet_data
                    .take_cse_before_images()
                    .map(|images| (sheet as u32, images))
            })
            .collect()
    }

    pub(super) fn restore_axis_before_images(&mut self, images: SavedImages, edit: CseAxisEdit) {
        for (sheet, images) in images {
            let mut restored = CseBeforeImages::with_capacity(images.len());
            for (&anchor, before) in images.iter() {
                if let Some((destination, before)) =
                    self.relocate_cse_before_image(&edit, sheet, anchor, before)
                {
                    restored.insert(destination, before);
                }
            }
            self.workbook.worksheets[sheet as usize]
                .sheet_data
                .restore_cse_before_images(restored);
        }
    }

    fn relocate_cse_before_image(
        &mut self,
        edit: &CseAxisEdit,
        sheet: u32,
        anchor: (i32, i32),
        before: &Arc<CseBeforeImage>,
    ) -> Option<((i32, i32), Arc<CseBeforeImage>)> {
        let destination = edit.array_destination(sheet, anchor, before.extent)?;
        let ws = &self.workbook.worksheets[sheet as usize];
        if !matches!(
            ws.cell(destination.0, destination.1).as_deref(),
            Some(Cell::ArrayFormula { kind: ArrayKind::Cse, r, .. }) if *r == before.extent
        ) {
            return None;
        }
        if destination == anchor && !before.cells.values().any(Cell::has_formula) {
            return Some((destination, Arc::clone(before)));
        }
        let translate = |(row, column): (i32, i32)| {
            (
                row + destination.0 - anchor.0,
                column + destination.1 - anchor.1,
            )
        };
        let mut cells = std::collections::HashMap::with_capacity(before.cells.len());
        for (&position, cell) in &before.cells {
            let target = translate(position);
            let mut cell = cell.clone();
            if let Some(formula) = cell.get_formula() {
                let (node, _) = self
                    .parsed_formulas
                    .get(sheet as usize)?
                    .get(formula as usize)?;
                if let Cow::Owned(node) = edit.rewrite(sheet, position, target, node)? {
                    let style = cell.get_style();
                    let analysis = run_static_analysis_on_node(&node);
                    let dynamic = !matches!(analysis, StaticResult::Scalar);
                    let formula = self.shared_formula_index(sheet, node, analysis).ok()?;
                    cell = if dynamic {
                        Cell::ArrayFormula {
                            kind: ArrayKind::Dynamic,
                            f: formula,
                            s: style,
                            r: (1, 1),
                            v: FormulaValue::Unevaluated,
                        }
                    } else {
                        Cell::new_formula(formula, style)
                    };
                }
            }
            cells.insert(target, cell);
        }
        let styles = before
            .styles
            .iter()
            .map(|(&position, change)| (translate(position), change.clone()))
            .collect();
        Some((
            destination,
            Arc::new(CseBeforeImage {
                extent: before.extent,
                cells,
                styles,
            }),
        ))
    }
}
