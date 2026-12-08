// This are properties of the workbook that are not permanently stored
// They only happen at 'runtime' while the workbook is being used:
//
// * What are we editing
// * Are we copying styles?
// * Are we extending a cell? (by pulling the cell outline handle down, for instance)
// * The zoom of the sheet
//
// Editing the cell is the most complex operation.
//
// * What cell are we editing?
// * Are we doing that from the cell editor or the formula editor?
// * What is the text content of the cell right now
// * The active ranges can technically be computed from the text.
//   Those are the ranges or cells that appear in the formula

import type { CellStyle, Model } from "@ironcalc/wasm";
import { rangeToStr } from "./util";

export interface SheetRange {
  sheet: number;
  rowStart: number;
  rowEnd: number;
  columnStart: number;
  columnEnd: number;
}

export type CutRange = Omit<SheetRange, "sheet"> & {
  model: Model;
  sheetInstanceId: string;
};

export enum AreaType {
  rowsDown = 0,
  columnsRight = 1,
  rowsUp = 2,
  columnsLeft = 3,
}

export interface Area {
  type: AreaType;
  rowStart: number;
  rowEnd: number;
  columnStart: number;
  columnEnd: number;
}

// Active ranges are ranges in the sheet that are highlighted when editing a formula
export interface ActiveRange {
  sheet: number;
  rowStart: number;
  rowEnd: number;
  columnStart: number;
  columnEnd: number;
  color: string;
}

export interface ReferencedRange {
  range: SheetRange;
  // A model range anchor that follows the range through sheet, row and column
  // changes (see `syncEditingCell`)
  rangeAnchor: number;
  str: string;
  anchorRow: number;
  anchorColumn: number;
}

type Focus = "cell" | "formula-bar";
type EditorMode = "accept" | "edit";

// In "edit" mode arrow keys will move you around the text in the editor
// In "accept" mode arrow keys will accept the content and move to the next cell or select another cell

// The cell that we are editing
export interface EditingCell {
  model: Model;
  // A model range anchor on the edited cell. Sheets, rows and columns can move
  // while a cell is edited (another user can insert, delete or move them):
  // `syncEditingCell` finds the cell again through it.
  cellAnchor: number;
  // Where the edited cell was at the last `syncEditingCell`
  sheet: number;
  row: number;
  column: number;
  // raw text in the editor
  text: string;
  // position of the cursor
  cursorStart: number;
  cursorEnd: number;
  // referenced range
  referencedRange: ReferencedRange | null;
  needsReplacementReference: boolean;
  focus: Focus;
  activeRanges: ActiveRange[];
  mode: EditorMode;
  editorWidth: number;
  editorHeight: number;
}

// Those are styles that are copied
type AreaStyles = CellStyle[][];

// The zoom of the sheet, in percent (Excel's range)
export const MIN_ZOOM = 10;
export const MAX_ZOOM = 400;
const ZOOM_STEP = 10;

/**
 * Whether a draft can be kept on its cell while sheets, rows and columns
 * change. Older WASM builds cannot, so their cells are read-only.
 */
export function canStartCellDrafts(model: Model): boolean {
  return typeof model.createRangeAnchor === "function";
}

// After the host replaced a model it may already be freed.
function releaseRangeAnchor(model: Model, anchor: number) {
  try {
    model.releaseRangeAnchor(anchor);
  } catch {
    // Nothing to release
  }
}

// Maps one axis of a reference onto where its anchor is now (`first` to
// `last`). The reference keeps its direction and the end it grows from.
function followAxis(
  start: number,
  end: number,
  anchor: number,
  first: number,
  last: number,
): [number, number, number] {
  const [newStart, newEnd] = start <= end ? [first, last] : [last, first];
  const newAnchor =
    anchor === start
      ? newStart
      : anchor === end
        ? newEnd
        : Math.min(
            last,
            Math.max(first, anchor + first - Math.min(start, end)),
          );
  return [newStart, newEnd, newAnchor];
}

export function clampZoom(zoom: number): number {
  return Math.min(MAX_ZOOM, Math.max(MIN_ZOOM, zoom));
}

// The next zoom levels in steps of 10%, from the current one: 105% goes to
// 110% and to 100%
export function zoomInLevel(zoom: number): number {
  return clampZoom((Math.floor(zoom / ZOOM_STEP) + 1) * ZOOM_STEP);
}

export function zoomOutLevel(zoom: number): number {
  return clampZoom((Math.ceil(zoom / ZOOM_STEP) - 1) * ZOOM_STEP);
}

export class WorkbookState {
  private extendToArea: Area | null;
  private copyStyles: AreaStyles | null;
  private cell: EditingCell | null;
  // The anchor of the edited cell's current reference. Some editing code
  // drops the reference by setting it to null: the anchor is then released
  // at the next `releaseStaleReferenceAnchor`.
  private referenceAnchor: { model: Model; anchor: number } | null;
  private cutRange: CutRange | null;
  private selecting: boolean;
  private zoom: number;
  private focusCell: boolean;

  constructor() {
    // the extendTo area is the area we are covering
    this.extendToArea = null;
    this.copyStyles = null;
    this.cell = null;
    this.referenceAnchor = null;
    this.cutRange = null;
    this.selecting = false;
    this.zoom = 100;
    this.focusCell = false;
  }

  // Shade the active cell's row and column (visual only and not saved in the file)
  getFocusCell(): boolean {
    return this.focusCell;
  }

  setFocusCell(value: boolean): void {
    this.focusCell = value;
  }

  // The zoom of the sheet, in percent
  getZoom(): number {
    return this.zoom;
  }

  setZoom(zoom: number): void {
    this.zoom = clampZoom(zoom);
  }

  isSelecting(): boolean {
    return this.selecting;
  }

  setSelecting(value: boolean): void {
    this.selecting = value;
  }

  getExtendToArea(): Area | null {
    return this.extendToArea;
  }

  clearExtendToArea(): void {
    this.extendToArea = null;
  }

  setExtendToArea(area: Area): void {
    this.extendToArea = area;
  }

  setCopyStyles(styles: AreaStyles | null): void {
    this.copyStyles = styles;
  }

  getCopyStyles(): AreaStyles | null {
    return this.copyStyles;
  }

  setActiveRanges(activeRanges: ActiveRange[]) {
    if (!this.cell) {
      return;
    }
    this.cell.activeRanges = activeRanges;
  }

  getActiveRanges(): ActiveRange[] {
    return this.cell?.activeRanges || [];
  }

  getEditingCell(): EditingCell | null {
    return this.cell;
  }

  startEditingCell(
    model: Model,
    cell: Omit<
      EditingCell,
      "model" | "cellAnchor" | "referencedRange" | "needsReplacementReference"
    >,
  ) {
    this.clearEditingCell();
    if (!canStartCellDrafts(model)) {
      return;
    }
    const { sheet, row, column } = cell;
    let cellAnchor: number;
    try {
      cellAnchor = model.createRangeAnchor(sheet, row, column, row, column);
    } catch {
      return;
    }
    this.cell = {
      ...cell,
      model,
      cellAnchor,
      referencedRange: null,
      needsReplacementReference: false,
    };
  }

  /**
   * Resolves the edited cell and the pending reference against this model.
   * Losing the edited cell (its sheet, row or column was deleted, or the
   * model was replaced) cancels the edit. Losing the reference leaves the
   * draft open for the user to repair before committing it.
   */
  syncEditingCell(model: Model): EditingCell | null {
    const cell = this.cell;
    if (!cell) {
      return null;
    }
    const position =
      cell.model === model ? model.getRangeAnchor(cell.cellAnchor) : undefined;
    if (!position) {
      this.clearEditingCell();
      this.restoreVisibleSheet(model);
      return null;
    }
    cell.sheet = position.sheet;
    cell.row = position.row_start;
    cell.column = position.column_start;
    this.releaseStaleReferenceAnchor();
    const reference = cell.referencedRange;
    if (reference) {
      const moved = model.getRangeAnchor(reference.rangeAnchor);
      const name = moved && model.getWorksheetsProperties()[moved.sheet]?.name;
      if (!moved || name === undefined) {
        cell.referencedRange = null;
        cell.needsReplacementReference = true;
        this.releaseStaleReferenceAnchor();
      } else {
        const { range } = reference;
        const [rowStart, rowEnd, anchorRow] = followAxis(
          range.rowStart,
          range.rowEnd,
          reference.anchorRow,
          moved.row_start,
          moved.row_end,
        );
        const [columnStart, columnEnd, anchorColumn] = followAxis(
          range.columnStart,
          range.columnEnd,
          reference.anchorColumn,
          moved.column_start,
          moved.column_end,
        );
        Object.assign(range, {
          sheet: moved.sheet,
          rowStart,
          rowEnd,
          columnStart,
          columnEnd,
        });
        reference.anchorRow = anchorRow;
        reference.anchorColumn = anchorColumn;
        reference.str = rangeToStr(range, cell.sheet, name);
      }
    }
    return cell;
  }

  setEditingReference(
    range: SheetRange,
    anchorRow: number,
    anchorColumn: number,
  ): boolean {
    const cell = this.cell;
    const sheet = cell?.model.getWorksheetsProperties()[range.sheet];
    if (!cell || !sheet) {
      return false;
    }
    let rangeAnchor: number;
    try {
      rangeAnchor = cell.model.createRangeAnchor(
        range.sheet,
        Math.min(range.rowStart, range.rowEnd),
        Math.min(range.columnStart, range.columnEnd),
        Math.max(range.rowStart, range.rowEnd),
        Math.max(range.columnStart, range.columnEnd),
      );
    } catch {
      return false;
    }
    cell.referencedRange = {
      range,
      rangeAnchor,
      str: rangeToStr(range, cell.sheet, sheet.name),
      anchorRow,
      anchorColumn,
    };
    cell.needsReplacementReference = false;
    this.releaseStaleReferenceAnchor();
    this.referenceAnchor = { model: cell.model, anchor: rangeAnchor };
    return true;
  }

  private releaseStaleReferenceAnchor() {
    const tracked = this.referenceAnchor;
    if (!tracked) {
      return;
    }
    const cell = this.cell;
    const current =
      cell && cell.model === tracked.model
        ? cell.referencedRange?.rangeAnchor
        : undefined;
    if (current !== tracked.anchor) {
      releaseRangeAnchor(tracked.model, tracked.anchor);
      this.referenceAnchor = null;
    }
  }

  /**
   * Drops the edit in progress, as Escape does: the view returns to the
   * edited cell's sheet, which the user may have left to pick a reference,
   * if it is still there and visible. A hidden sheet is never left selected.
   */
  cancelEditingCell(model: Model) {
    const cell = this.syncEditingCell(model);
    this.clearEditingCell();
    this.restoreVisibleSheet(model, cell?.sheet);
  }

  private restoreVisibleSheet(model: Model, preferredSheet?: number) {
    const sheets = model.getWorksheetsProperties();
    const selectedSheet = model.getSelectedSheet();
    let restoreSheet =
      preferredSheet !== undefined &&
      sheets[preferredSheet]?.state === "visible"
        ? preferredSheet
        : -1;
    if (restoreSheet === -1 && sheets[selectedSheet]?.state !== "visible") {
      restoreSheet = sheets.findIndex((sheet) => sheet.state === "visible");
    }
    if (restoreSheet !== -1 && restoreSheet !== selectedSheet) {
      model.setSelectedSheet(restoreSheet);
    }
  }

  setEditingCell(cell: EditingCell) {
    this.cell = cell;
  }

  clearEditingCell() {
    const cell = this.cell;
    this.cell = null;
    if (cell) {
      releaseRangeAnchor(cell.model, cell.cellAnchor);
    }
    this.releaseStaleReferenceAnchor();
  }

  isCellEditorActive(): boolean {
    if (this.cell) {
      return this.cell.focus === "cell";
    }
    return false;
  }

  isFormulaEditorActive(): boolean {
    if (this.cell) {
      return this.cell.focus === "formula-bar";
    }
    return false;
  }

  getEditingText(): string {
    const cell = this.cell;
    if (cell) {
      const str = cell.referencedRange?.str || "";
      if (str === "") {
        return cell.text;
      } else {
        // insert str at the cursor position
        const cursorPos = cell.cursorStart;
        return (
          cell.text.substring(0, cursorPos) +
          str +
          cell.text.substring(cursorPos)
        );
      }
    }
    return "";
  }

  setCutRange(range: CutRange): void {
    this.cutRange = range;
  }

  clearCutRange(): void {
    this.cutRange = null;
  }

  getCutRange(): CutRange | null {
    return this.cutRange;
  }
}
