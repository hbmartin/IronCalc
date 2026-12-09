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
import { type DraftInput, displayDraft } from "./Editor/rebaseInput";
import { rangeToStr } from "./util";
import { LAST_COLUMN, LAST_ROW } from "./WorksheetCanvas/constants";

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
  rowAnchor: number | null;
  columnAnchor: number | null;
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
  missingReferenceAt: number | null;
  inputRevision: number;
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
  return (
    typeof model.createRangeAnchor === "function" &&
    typeof model.getRangeAnchor === "function" &&
    typeof model.releaseRangeAnchor === "function"
  );
}

// After the host replaced a model it may already be freed.
function releaseRangeAnchor(model: Model, anchor: number) {
  try {
    model.releaseRangeAnchor(anchor);
  } catch {
    // Nothing to release
  }
}

function createAxisAnchor(
  model: Model,
  sheet: number,
  position: number,
  rows: boolean,
) {
  // Use the full orthogonal axis so deleting the fixed row does not also
  // erase the identity of the fixed column (or vice versa).
  return rows
    ? model.createRangeAnchor(sheet, position, 1, position, LAST_COLUMN)
    : model.createRangeAnchor(sheet, 1, position, LAST_ROW, position);
}

// Preserve the ordering of the rectangle and follow the fixed line even
// when it crosses the other end. Fall back to the corresponding surviving
// position when the fixed line itself was deleted.
function followAxis(
  start: number,
  end: number,
  anchor: number,
  first: number,
  last: number,
  movedAnchor: number | undefined,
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
  return [
    newStart,
    newEnd,
    Math.min(last, Math.max(first, movedAnchor ?? newAnchor)),
  ];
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
  private gridClipboardCommand: "copy" | "cut" | null = null;
  private cutRange: CutRange | null;
  private selecting: boolean;
  private zoom: number;
  private focusCell: boolean;

  constructor() {
    // the extendTo area is the area we are covering
    this.extendToArea = null;
    this.copyStyles = null;
    this.cell = null;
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
      | "model"
      | "cellAnchor"
      | "referencedRange"
      | "missingReferenceAt"
      | "inputRevision"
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
      missingReferenceAt: null,
      inputRevision: 0,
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
    const reference = cell.referencedRange;
    if (reference) {
      const moved = model.getRangeAnchor(reference.rangeAnchor);
      const name = moved && model.getWorksheetsProperties()[moved.sheet]?.name;
      if (!moved || name === undefined) {
        cell.missingReferenceAt = cell.cursorStart;
        this.clearEditingReference(cell);
      } else {
        const { range } = reference;
        const fixedRow =
          reference.rowAnchor === null
            ? undefined
            : model.getRangeAnchor(reference.rowAnchor)?.row_start;
        const fixedColumn =
          reference.columnAnchor === null
            ? undefined
            : model.getRangeAnchor(reference.columnAnchor)?.column_start;
        const [rowStart, rowEnd, anchorRow] = followAxis(
          range.rowStart,
          range.rowEnd,
          reference.anchorRow,
          moved.row_start,
          moved.row_end,
          fixedRow,
        );
        const [columnStart, columnEnd, anchorColumn] = followAxis(
          range.columnStart,
          range.columnEnd,
          reference.anchorColumn,
          moved.column_start,
          moved.column_end,
          fixedColumn,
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
        if (fixedRow !== anchorRow) {
          reference.rowAnchor = this.replaceAxisAnchor(
            cell,
            reference.rowAnchor,
            moved.sheet,
            anchorRow,
            true,
          );
        }
        if (fixedColumn !== anchorColumn) {
          reference.columnAnchor = this.replaceAxisAnchor(
            cell,
            reference.columnAnchor,
            moved.sheet,
            anchorColumn,
            false,
          );
        }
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
    const created: number[] = [];
    try {
      const rangeAnchor = cell.model.createRangeAnchor(
        range.sheet,
        Math.min(range.rowStart, range.rowEnd),
        Math.min(range.columnStart, range.columnEnd),
        Math.max(range.rowStart, range.rowEnd),
        Math.max(range.columnStart, range.columnEnd),
      );
      created.push(rangeAnchor);
      const rowAnchor = createAxisAnchor(
        cell.model,
        range.sheet,
        anchorRow,
        true,
      );
      created.push(rowAnchor);
      const columnAnchor = createAxisAnchor(
        cell.model,
        range.sheet,
        anchorColumn,
        false,
      );
      created.push(columnAnchor);
      const str = rangeToStr(range, cell.sheet, sheet.name);
      if (cell.missingReferenceAt !== null) {
        cell.cursorStart = cell.missingReferenceAt;
        cell.cursorEnd = cell.cursorStart;
      }
      if (str !== cell.referencedRange?.str) {
        cell.inputRevision += 1;
      }
      this.clearEditingReference(cell);
      cell.referencedRange = {
        range: { ...range },
        rangeAnchor,
        rowAnchor,
        columnAnchor,
        str,
        anchorRow,
        anchorColumn,
      };
      cell.missingReferenceAt = null;
      return true;
    } catch {
      for (const id of created) {
        releaseRangeAnchor(cell.model, id);
      }
      return false;
    }
  }

  private replaceAxisAnchor(
    cell: EditingCell,
    old: number | null,
    sheet: number,
    position: number,
    rows: boolean,
  ) {
    if (old !== null) {
      releaseRangeAnchor(cell.model, old);
    }
    try {
      return createAxisAnchor(cell.model, sheet, position, rows);
    } catch {
      return null;
    }
  }

  private clearEditingReference(cell: EditingCell) {
    const reference = cell.referencedRange;
    if (!reference) {
      return;
    }
    cell.referencedRange = null;
    for (const id of [
      reference.rangeAnchor,
      reference.rowAnchor,
      reference.columnAnchor,
    ]) {
      if (id !== null) {
        releaseRangeAnchor(cell.model, id);
      }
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

  updateEditingText(
    cell: EditingCell,
    text: string,
    start: number,
    end: number,
    missingReferenceAt: number | null,
  ) {
    if (
      cell.text !== text ||
      cell.referencedRange ||
      cell.missingReferenceAt !== missingReferenceAt
    ) {
      cell.inputRevision += 1;
    }
    this.clearEditingReference(cell);
    cell.text = text;
    cell.cursorStart = start;
    cell.cursorEnd = end;
    cell.missingReferenceAt = missingReferenceAt;
  }

  /**
   * Follows the caret the user moved in the editor, so a pick lands where it
   * shows. A pending reference is drawn at the cursor and stays where it is:
   * the next input turns it into text.
   */
  setEditingSelection(cell: EditingCell, start: number, end: number) {
    if (cell.referencedRange) {
      return;
    }
    cell.cursorStart = start;
    cell.cursorEnd = end;
  }

  clearEditingCell() {
    const cell = this.cell;
    this.cell = null;
    if (cell) {
      this.clearEditingReference(cell);
      releaseRangeAnchor(cell.model, cell.cellAnchor);
    }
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

  getEditingInput(): DraftInput {
    const cell = this.cell;
    const text = cell?.text ?? "";
    if (cell?.referencedRange) {
      return {
        text,
        reference: {
          at: cell.cursorStart,
          text: cell.referencedRange.str,
          missing: false,
        },
      };
    }
    const at = cell?.missingReferenceAt ?? null;
    return {
      text,
      reference: at === null ? null : { at, text: "#REF!", missing: true },
    };
  }

  getEditingText(): string {
    return displayDraft(this.getEditingInput());
  }

  runGridClipboardCommand(kind: "copy" | "cut", command: () => void) {
    const previous = this.gridClipboardCommand;
    this.gridClipboardCommand = kind;
    try {
      command();
    } finally {
      this.gridClipboardCommand = previous;
    }
  }

  getGridClipboardCommand() {
    return this.gridClipboardCommand;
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
