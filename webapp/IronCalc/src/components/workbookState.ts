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
  sheetInstanceId: string;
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
  // The sheet's index. Sheets can move while a cell is edited (another user
  // can move or delete them): `syncEditingCell` finds it again by instance id.
  sheet: number;
  sheetInstanceId: string;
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
      | "sheetInstanceId"
      | "referencedRange"
      | "needsReplacementReference"
    >,
  ) {
    const sheetInstanceId =
      model.getWorksheetsProperties()[cell.sheet]?.instance_id;
    this.cell = sheetInstanceId
      ? {
          ...cell,
          model,
          sheetInstanceId,
          referencedRange: null,
          needsReplacementReference: false,
        }
      : null;
  }

  /**
   * Resolves the edited sheet and the pending reference against this model.
   * Losing the edited sheet cancels the edit. Losing the reference leaves
   * the draft open for the user to repair before committing it.
   */
  syncEditingCell(model: Model): EditingCell | null {
    const cell = this.cell;
    if (!cell) {
      return null;
    }
    const sheets = model.getWorksheetsProperties();
    const sheet = sheets.findIndex(
      (properties) => properties.instance_id === cell.sheetInstanceId,
    );
    if (cell.model !== model || sheet === -1) {
      this.clearEditingCell();
      this.restoreVisibleSheet(model);
      return null;
    }
    cell.sheet = sheet;
    const reference = cell.referencedRange;
    if (reference) {
      const referenceSheet = sheets.findIndex(
        (properties) => properties.instance_id === reference.sheetInstanceId,
      );
      if (referenceSheet === -1) {
        cell.referencedRange = null;
        cell.needsReplacementReference = true;
      } else {
        reference.range.sheet = referenceSheet;
        reference.str = rangeToStr(
          reference.range,
          cell.sheet,
          sheets[referenceSheet].name,
        );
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
    if (!cell || !sheet?.instance_id) {
      return false;
    }
    cell.referencedRange = {
      range,
      sheetInstanceId: sheet.instance_id,
      str: rangeToStr(range, cell.sheet, sheet.name),
      anchorRow,
      anchorColumn,
    };
    cell.needsReplacementReference = false;
    return true;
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
    this.cell = null;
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
