import type { HorizontalAlignment, VerticalAlignment } from "@ironcalc/wasm";
import type { MergeCellsOperation } from "../Toolbar/Toolbar";

/**
 * Actions a host application can run on the workbook through the widget's
 * imperative handle (`IronCalcHandle.workbook`).
 *
 * Every action operates on the current selection, mutates the model and
 * repaints the widget. They are the same functions the toolbar and the
 * keyboard shortcuts use, so the host gets identical behaviour. Mutating
 * actions are ignored when the widget is not editable (`canEdit` is false).
 */
export interface WorkbookActions {
  refresh: () => void;
  /**
   * Undoes the last edit. When a merge, paste or autofill conflict blocks the
   * entry, the widget shows recovery options, replacing any it was showing
   * for an earlier blocked undo or redo. Other failures are shown to the user
   * and rethrown, so the host can react (e.g. resync). The widget's alert
   * closes when the widget becomes read-only or shows another model, so a host
   * that reacts that way reports the failure itself.
   */
  undo: () => void;
  /** Redoes the last undone edit; reports failures the same way as `undo`. */
  redo: () => void;
  copy: () => void;
  cut: () => void;
  paste: () => void;
  toggleBold: () => void;
  toggleItalic: () => void;
  toggleUnderline: () => void;
  toggleStrikethrough: () => void;
  setHorizontalAlignment: (alignment: HorizontalAlignment) => void;
  setVerticalAlignment: (alignment: VerticalAlignment) => void;
  setWrapText: (wrap: boolean) => void;
  setNumberFormat: (numberFormat: string) => void;
  setFontSize: (size: number) => void;
  increaseFontSize: (delta: number) => void;
  clearFormatting: () => void;
  insertRowsAbove: () => void;
  insertRowsBelow: () => void;
  insertColumnsLeft: () => void;
  insertColumnsRight: () => void;
  openConditionalFormatting: () => void;
  openNamedRanges: () => void;
  openNamedFunctions: () => void;
  openThemes: () => void;
  openNamedStyles: () => void;
  openLinkDialog: () => void;
  mergeCells: (operation: MergeCellsOperation) => void;
  getMergeCellsState: () => {
    canMerge: boolean;
    canMergeAcross: boolean;
    canMergeDown: boolean;
    canUnmerge: boolean;
  };
  openCustomNumberFormat: () => void;
  downloadSelectionAsPng: () => void;
  /** The zoom of the sheet in percent, clamped to 10%..400%. */
  setZoom: (zoom: number) => void;
  /** The next zoom level in steps of 10%. */
  zoomIn: () => void;
  zoomOut: () => void;
  /** Whether the selected cell's row and column are shaded. */
  getFocusCell: () => boolean;
  setFocusCell: (on: boolean) => void;
}
