//! Isolated, sparse preparation. Nothing is published until every operation succeeds.
use super::clipboard::{ClipboardData, ClipboardPastePlan, ClipboardTuple};
use crate::{
    expressions::types::Area,
    types::{Cell, Workbook, Worksheet},
    Model, UserModel,
};
use std::collections::{HashMap, HashSet};

pub(super) struct PreparedClipboard<'a> {
    staged: UserModel<'a>,
    cells: Vec<(u32, i32, i32, Option<Cell>)>,
    replay: crate::display::DisplayDelta,
    links: Vec<((u32, i32, i32), Option<crate::types::Link>)>,
}

// Balanced spatial bounds avoid checking every array-owner rectangle per write.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Rectangle {
    row: i64,
    column: i64,
    bottom: i64,
    right: i64,
}
impl Rectangle {
    fn of(a: &Area) -> Self {
        Self {
            row: i64::from(a.row),
            column: i64::from(a.column),
            bottom: i64::from(a.row) + i64::from(a.height),
            right: i64::from(a.column) + i64::from(a.width),
        }
    }
    fn contains(self, row: i64, column: i64) -> bool {
        self.row <= row && row < self.bottom && self.column <= column && column < self.right
    }
    fn covers(self, other: Self) -> bool {
        self.row <= other.row
            && self.column <= other.column
            && self.bottom >= other.bottom
            && self.right >= other.right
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
struct RectangleIndex {
    bounds: Rectangle,
    children: Option<(Box<Self>, Box<Self>)>,
}
impl RectangleIndex {
    fn build(mut rectangles: Vec<Rectangle>) -> Option<Box<Self>> {
        let bounds = rectangles.iter().copied().reduce(Rectangle::union)?;
        let children = if rectangles.len() == 1 {
            None
        } else {
            let rows = bounds.bottom - bounds.row >= bounds.right - bounds.column;
            rectangles.sort_unstable_by_key(|r| {
                if rows {
                    r.row + r.bottom
                } else {
                    r.column + r.right
                }
            });
            let right = rectangles.split_off(rectangles.len() / 2);
            Some((Self::build(rectangles)?, Self::build(right)?))
        };
        Some(Box::new(Self { bounds, children }))
    }
    fn contains(&self, row: i64, column: i64, visits: &mut usize) -> bool {
        *visits += 1;
        self.bounds.contains(row, column)
            && self.children.as_ref().is_none_or(|(a, b)| {
                a.contains(row, column, visits) || b.contains(row, column, visits)
            })
    }
}
#[derive(Default)]
struct ClipboardFootprintBuilder {
    points: HashSet<(u32, i32, i32)>,
    rectangles: HashMap<u32, HashSet<Rectangle>>,
    primary: HashMap<u32, Vec<Rectangle>>,
}
struct ClipboardFootprint {
    points: HashSet<(u32, i32, i32)>,
    primary: HashMap<u32, Vec<Rectangle>>,
    indexes: HashMap<u32, Box<RectangleIndex>>,
    #[cfg(test)]
    visits: std::cell::Cell<usize>,
}
impl ClipboardFootprintBuilder {
    fn new(primary: &[Area]) -> Self {
        let mut result = Self::default();
        for area in primary {
            result
                .primary
                .entry(area.sheet)
                .or_default()
                .push(Rectangle::of(area));
        }
        result
    }
    fn include(&mut self, area: &Area) {
        if area.width == 1 && area.height == 1 {
            self.points.insert((area.sheet, area.row, area.column));
        } else {
            self.rectangles
                .entry(area.sheet)
                .or_default()
                .insert(Rectangle::of(area));
        }
    }
    fn finish(self) -> ClipboardFootprint {
        let mut indexes = HashMap::new();
        for (sheet, rectangles) in self.rectangles {
            let rectangles = rectangles
                .into_iter()
                .filter(|r| {
                    !self
                        .primary
                        .get(&sheet)
                        .is_some_and(|primary| primary.iter().any(|p| p.covers(*r)))
                })
                .collect();
            if let Some(index) = RectangleIndex::build(rectangles) {
                indexes.insert(sheet, index);
            }
        }
        ClipboardFootprint {
            points: self.points,
            primary: self.primary,
            indexes,
            #[cfg(test)]
            visits: std::cell::Cell::new(0),
        }
    }
}
impl ClipboardFootprint {
    fn contains(&self, (sheet, row, column): (u32, i32, i32)) -> bool {
        if self.points.contains(&(sheet, row, column)) {
            return true;
        }
        let (row, column) = (i64::from(row), i64::from(column));
        if self
            .primary
            .get(&sheet)
            .is_some_and(|primary| primary.iter().any(|r| r.contains(row, column)))
        {
            return true;
        }
        let mut visits = 0;
        let result = self
            .indexes
            .get(&sheet)
            .is_some_and(|index| index.contains(row, column, &mut visits));
        #[cfg(test)]
        self.visits.set(self.visits.get() + visits);
        result
    }
    fn check(&self, position: (u32, i32, i32)) -> Result<(), String> {
        if self.contains(position) {
            Ok(())
        } else {
            Err("Clipboard preparation wrote outside its validated footprint".into())
        }
    }
}

impl<'a> UserModel<'a> {
    pub(super) fn prepare_clipboard_commit(
        &self,
        source_sheet: u32,
        source_range: ClipboardTuple,
        clipboard: &ClipboardData,
        is_cut: bool,
        plan: ClipboardPastePlan,
    ) -> Result<PreparedClipboard<'a>, String> {
        let (r1, c1, r2, c2) = source_range;
        let view = self.get_selected_view();
        let mut areas = vec![
            Area {
                sheet: source_sheet,
                row: r1,
                column: c1,
                width: c2 - c1 + 1,
                height: r2 - r1 + 1,
            },
            Area {
                sheet: view.sheet,
                row: view.row,
                column: view.column,
                width: c2 - c1 + 1,
                height: r2 - r1 + 1,
            },
        ];
        for m in self.model.get_merged_cells(source_sheet)? {
            if m.intersects(r1, c1, c2 - c1 + 1, r2 - r1 + 1) {
                let row = m.row + view.row - r1;
                let column = m.column + view.column - c1;
                // Invalid translated merges are skipped by the prepared operation.
                if row > 0
                    && column > 0
                    && row + m.height - 1 <= crate::constants::LAST_ROW
                    && column + m.width - 1 <= crate::constants::LAST_COLUMN
                {
                    areas.push(Area {
                        sheet: view.sheet,
                        row,
                        column,
                        width: m.width,
                        height: m.height,
                    });
                }
            }
        }
        for &(sheet, row, column, _) in &plan.formula_updates {
            areas.push(Area {
                sheet,
                row,
                column,
                width: 1,
                height: 1,
            });
        }
        let mut positions = HashSet::new();
        let mut owners = HashSet::new();
        let mut footprint = ClipboardFootprintBuilder::new(&areas[..2]);
        while let Some(area) = areas.pop() {
            footprint.include(&area);
            let ws = self.model.workbook.worksheet(area.sheet)?;
            for row in area.row..area.row + area.height {
                for (column, cell) in ws.sheet_data.cells_in_row_between(
                    row,
                    area.column,
                    area.column + area.width - 1,
                ) {
                    positions.insert((area.sheet, row, column));
                    let anchor = match &*cell {
                        Cell::SpillCell { a, .. } => Some(*a),
                        Cell::ArrayFormula { .. } => Some((row, column)),
                        _ => None,
                    };
                    if let Some((r, c)) = anchor {
                        if owners.insert((area.sheet, r, c)) {
                            if let Some(Cell::ArrayFormula { r: (w, h), .. }) =
                                ws.cell(r, c).as_deref()
                            {
                                areas.push(Area {
                                    sheet: area.sheet,
                                    row: r,
                                    column: c,
                                    width: *w,
                                    height: *h,
                                });
                            }
                        }
                    }
                }
            }
        }
        let footprint = footprint.finish();
        let mut staged = UserModel::from_model(self.model.clipboard_stage(&positions));
        staged.view = self.view.clone();
        staged.pause_evaluation = true;
        let mut scope = crate::display::DisplayEditGuard::new(&mut staged);
        scope.target().model.start_display_journal();
        scope.target().paste_from_clipboard_in_display_edit(
            source_sheet,
            source_range,
            clipboard,
            is_cut,
            plan,
            &|staged, cell| {
                let model = if footprint.contains((cell.sheet, cell.row, cell.column)) {
                    staged
                } else {
                    &self.model
                };
                model.get_style_for_cell(cell.sheet, cell.row, cell.column)
            },
        )?;
        #[cfg(test)]
        if let Some(hook) = self.model.evaluation.display.paste_hook {
            hook(&mut scope.target().model);
        }
        let cells = scope.target().model.prepared_display_cells();
        let links = scope.target().model.prepared_dynamic_links();
        for &(sheet, row, column, _) in &cells {
            footprint.check((sheet, row, column))?;
        }
        for &(position, _) in &links {
            footprint.check(position)?;
        }
        // Manual links live in worksheet metadata, outside the cell observer.
        for (sheet, (original, staged)) in self
            .model
            .workbook
            .worksheets
            .iter()
            .zip(&scope.target().model.workbook.worksheets)
            .enumerate()
        {
            for &(row, column) in original.links.keys().chain(staged.links.keys()) {
                if original.links.get(&(row, column)) != staged.links.get(&(row, column)) {
                    footprint.check((sheet as u32, row, column))?;
                }
            }
        }
        let replay = scope.target().model.take_display_journal();
        scope.cancel();
        scope.complete();
        Ok(PreparedClipboard {
            staged,
            cells,
            replay,
            links,
        })
    }

    pub(super) fn commit_clipboard(&mut self, prepared: PreparedClipboard<'a>) {
        let PreparedClipboard {
            mut staged,
            cells,
            replay,
            links,
        } = prepared;
        self.model.retain_prepared_replay(&replay);
        #[cfg(test)]
        {
            self.model.evaluation.display.paste_cells = cells.len();
            self.model.evaluation.display.cse_discovery_visits =
                staged.model.evaluation.display.cse_discovery_visits;
        }
        self.model.invalidate_calculation();
        for (sheet, row, column, cell) in cells {
            let data = &mut self.model.workbook.worksheets[sheet as usize].sheet_data;
            if let Some(cell) = cell {
                data.set_cell(row, column, cell);
            } else {
                data.remove_cell(row, column);
            }
        }
        for (live, planned) in self
            .model
            .workbook
            .worksheets
            .iter_mut()
            .zip(staged.model.workbook.worksheets)
        {
            live.shared_formulas = planned.shared_formulas;
            live.conditional_formatting = planned.conditional_formatting;
            live.merged_cells = planned.merged_cells;
            live.links = planned.links;
        }
        self.model.workbook.styles = staged.model.workbook.styles;
        self.model.workbook.shared_strings = staged.model.workbook.shared_strings;
        self.model.workbook.defined_names = staged.model.workbook.defined_names;
        self.model.parsed_formulas = staged.model.parsed_formulas;
        self.model.shared_formula_lookup = staged.model.shared_formula_lookup;
        self.model.shared_strings = staged.model.shared_strings;
        self.model.parsed_defined_names = staged.model.parsed_defined_names;
        self.model.parser = staged.model.parser;
        for (p, link) in links {
            if let Some(link) = link {
                if self.model.links.get(&p) != Some(&link) {
                    self.model.insert_dynamic_link(p, link);
                }
            } else {
                self.model.remove_dynamic_link(&p);
            }
        }
        self.view = staged.view;
        if let Some(entry) = staged.history.undo_stack.pop() {
            self.push_diff_list(entry.diffs);
        }
        self.evaluate_if_not_paused();
    }
}

impl<'a> Model<'a> {
    fn clipboard_stage(&self, positions: &HashSet<(u32, i32, i32)>) -> Model<'a> {
        let worksheets = self
            .workbook
            .worksheets
            .iter()
            .map(|ws| Worksheet {
                dimension: ws.dimension.clone(),
                cols: ws.cols.clone(),
                rows: ws.rows.clone(),
                name: ws.name.clone(),
                sheet_data: Default::default(),
                shared_formulas: ws.shared_formulas.clone(),
                sheet_id: ws.sheet_id,
                state: ws.state.clone(),
                color: ws.color.clone(),
                merged_cells: ws.merged_cells.clone(),
                comments: ws.comments.clone(),
                frozen_rows: ws.frozen_rows,
                frozen_columns: ws.frozen_columns,
                show_grid_lines: ws.show_grid_lines,
                conditional_formatting: ws.conditional_formatting.clone(),
                links: ws.links.clone(),
            })
            .collect();
        let workbook = Workbook {
            worksheets,
            shared_strings: self.workbook.shared_strings.clone(),
            defined_names: self.workbook.defined_names.clone(),
            named_functions: self.workbook.named_functions.clone(),
            styles: self.workbook.styles.clone(),
            name: self.workbook.name.clone(),
            settings: self.workbook.settings.clone(),
            metadata: self.workbook.metadata.clone(),
            tables: self.workbook.tables.clone(),
            theme: self.workbook.theme.clone(),
        };
        let mut model = Model {
            workbook,
            parsed_formulas: self.parsed_formulas.clone(),
            parsed_defined_names: self.parsed_defined_names.clone(),
            parsed_named_functions: self.parsed_named_functions.clone(),
            shared_strings: self.shared_strings.clone(),
            parser: self.parser.clone(),
            locale: self.locale,
            language: self.language,
            tz: self.tz.clone(),
            variable_stack: Default::default(),
            last_variable_id: 0,
            lambdas: Default::default(),
            last_lambda_id: 0,
            evaluation: Default::default(),
            dependency_index: None,
            cf_cache: Default::default(),
            links: self
                .links
                .iter()
                .filter(|(p, _)| positions.contains(p))
                .map(|(p, l)| (*p, l.clone()))
                .collect(),
            shared_formula_lookup: self.shared_formula_lookup.clone(),
        };
        for &(s, r, c) in positions {
            if let Some(cell) = self.workbook.worksheets[s as usize].cell(r, c) {
                model.workbook.worksheets[s as usize]
                    .sheet_data
                    .set_cell(r, c, cell.into_owned());
            }
        }
        model
    }
}

#[cfg(test)]
mod footprint_tests {
    use super::*;
    #[test]
    fn spatial_lookup_deduplicates_groups_and_bounds_query_work() {
        let mut f = ClipboardFootprintBuilder::default();
        for r in 0..100 {
            for c in 0..100 {
                let a = Area {
                    sheet: 0,
                    row: r * 4 + 1,
                    column: c * 4 + 1,
                    width: 2,
                    height: 2,
                };
                f.include(&a);
                f.include(&a);
            }
        }
        assert_eq!(f.rectangles[&0].len(), 10000);
        let f = f.finish();
        for (r, c) in [(1, 1), (201, 201), (397, 397), (400, 400)] {
            let before = f.visits.get();
            assert_eq!(f.contains((0, r, c)), r % 4 == 1 && c % 4 == 1);
            assert!(f.visits.get() - before < 80);
        }
        let before = f.visits.get();
        assert!(!f.contains((1, 1, 1)));
        assert_eq!(f.visits.get(), before);
    }
    #[test]
    fn primary_and_extreme_extents_do_not_expand_into_rows() {
        let a = Area {
            sheet: 0,
            row: 1,
            column: 1,
            width: 20,
            height: i32::MAX,
        };
        let mut f = ClipboardFootprintBuilder::new(&[a]);
        for r in 1..1000 {
            f.include(&Area {
                sheet: 0,
                row: r,
                column: 1,
                width: 2,
                height: 2,
            });
        }
        f.include(&Area {
            sheet: 1,
            row: i32::MAX - 1,
            column: i32::MAX - 1,
            width: i32::MAX,
            height: i32::MAX,
        });
        let f = f.finish();
        assert!(!f.indexes.contains_key(&0));
        assert!(f.contains((0, i32::MAX, 20)));
        assert!(!f.contains((0, i32::MAX, 21)));
        assert_eq!(f.visits.get(), 0);
        assert!(f.contains((1, i32::MAX, i32::MAX)));
    }
}
