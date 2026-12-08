import type {
  BorderOptions,
  IronCalcTheme,
  Link,
  Model,
  WorksheetProperties,
} from "@ironcalc/wasm";
import { type Color, getThemeList } from "@ironcalc/wasm";
import {
  type ForwardedRef,
  forwardRef,
  type RefObject,
  useCallback,
  useContext,
  useEffect,
  useImperativeHandle,
  useLayoutEffect,
  useRef,
  useState,
} from "react";
import { useTranslation } from "react-i18next";
import {
  type ClipboardInput,
  isOwnClipboard,
  readNativeClipboard,
  readToolbarClipboard,
  type WorkbookClipboard,
  writeWorkbookClipboard,
} from "../clipboard";
import FormulaBar from "../FormulaBar/FormulaBar";
import type { SaveError } from "../RightDrawer/NamedStyles/EditNamedStyle";
import RightDrawer, {
  DEFAULT_DRAWER_WIDTH,
  type DrawerType,
} from "../RightDrawer/RightDrawer";
import SheetTabBar from "../SheetTabBar";
import Toolbar, { type MergeCellsOperation } from "../Toolbar/Toolbar";
import {
  errorMessage,
  getCellAddress,
  getEditorSize,
  getFullRangeToString,
  type NavigationKey,
} from "../util";
import Worksheet from "../Worksheet/Worksheet";
import { LAST_COLUMN, LAST_ROW } from "../WorksheetCanvas/constants";
import type WorksheetCanvas from "../WorksheetCanvas/worksheetCanvas";
import {
  canStartCellDrafts,
  type WorkbookState,
  zoomInLevel,
  zoomOutLevel,
} from "../workbookState";
import useKeyboardNavigation from "./useKeyboardNavigation";
import type { WorkbookActions } from "./workbookActions";
import "./workbook.css";
import FormatPicker from "../FormatMenu/FormatPicker";
import { LinkDialog } from "../LinkDialog/LinkDialog";
import { Alert, Confirm } from "../Modal";
import { createModalScope, ModalScopeContext } from "../Modal/modalScope";
import { useModalState } from "../Modal/useModalState";
import {
  applyFollowingSettings,
  saveAndRedrawRegionalSettings,
} from "../RightDrawer/Settings/saveRegionalSettings";

function colorToParam(color: Color): string {
  if (color === undefined) {
    return "";
  }
  if (typeof color === "string") {
    return color;
  }
  return `[${color[0]}, ${color[1]}]`;
}

type WorkbookDialog =
  | {
      kind: "alert";
      title: string;
      message: string;
      // About a history replay, so a later successful replay closes it
      history: boolean;
    }
  | {
      // A blocked merge, paste, autofill or sheet entry that the model can skip
      kind: "blocked-history";
      direction: "undo" | "redo";
      error: Error;
    }
  | { kind: "number-format" }
  | { kind: "link"; sheet: number; row: number; column: number };

function isHistoryDialog(dialog: WorkbookDialog | undefined): boolean {
  return (
    dialog?.kind === "blocked-history" ||
    (dialog?.kind === "alert" && dialog.history)
  );
}

// Whether a successful undo or redo call closes the dialog. Any call
// supersedes the error that the skip prompt holds, so the model would refuse
// that skip: the prompt closes. An alert about history closes once an entry
// replays, in either direction, since that changes which entry comes next; a
// call with nothing to replay leaves it open.
function closesAfterReplay(dialog: WorkbookDialog, replayed: boolean): boolean {
  return (
    dialog.kind === "blocked-history" ||
    (dialog.kind === "alert" && dialog.history && replayed)
  );
}

interface WorkbookProperties {
  model: Model;
  workbookState: WorkbookState;
  /** When false, the toolbar is hidden, the formula bar is read-only and all edits are blocked. */
  canEdit?: boolean;
}

// The ref exposes the `WorkbookActions` so the host application can drive
// the workbook (see `IronCalcHandle.workbook`).
const Workbook = (
  props: WorkbookProperties & { rootRef: RefObject<HTMLDivElement | null> },
  ref: ForwardedRef<WorkbookActions>,
) => {
  const { model, workbookState, canEdit = true, rootRef } = props;
  const { t } = useTranslation();
  const modalScope = useContext(ModalScopeContext);
  const worksheetRef = useRef<{
    getCanvas: () => WorksheetCanvas | null;
  }>(null);
  const lastClipboard = useRef<WorkbookClipboard | null>(null);
  const clearPendingCut = useCallback(() => {
    if (lastClipboard.current?.cut) {
      lastClipboard.current = null;
      workbookState.clearCutRange();
    }
  }, [workbookState]);

  // Calling `setRedrawId((id) => id + 1);` forces a redraw
  // This is needed because `model` or `workbookState` can change without React being aware of it
  const setRedrawId = useState(0)[1];
  // While a draft is open its editor owns the keyboard: focusing the workbook
  // focuses that editor, so typing can never start another edit over it.
  const draftEditor = useCallback(
    (cell = workbookState.getEditingCell()) => {
      if (!cell) {
        return null;
      }
      const wrapper =
        cell.focus === "cell"
          ? "ic-worksheet-editor-wrapper"
          : "ic-formula-bar-editor-wrapper";
      return (
        rootRef.current?.querySelector<HTMLTextAreaElement>(
          `.${wrapper} textarea`,
        ) ?? null
      );
    },
    [rootRef, workbookState],
  );
  const focusEditingDraft = useCallback(() => {
    const cell = canEdit ? workbookState.syncEditingCell(model) : null;
    const editor = draftEditor(cell);
    if (!editor || editor.disabled) {
      return false;
    }
    editor.focus({ preventScroll: true });
    return editor.ownerDocument.activeElement === editor;
  }, [canEdit, draftEditor, model, workbookState]);
  const mayFocusWorkbook = useCallback(() => {
    return !rootRef.current?.ownerDocument.activeElement?.closest(
      ".ic-color-picker, .ic-advanced-color-picker-panel, .ic-border-picker, .ic-modal-dialog",
    );
  }, [rootRef]);
  const focusGrid = useCallback(() => {
    const root = rootRef.current;
    if (!root) {
      return;
    }
    root.focus({ preventScroll: true });
    // The browser needs a selection in the grid to dispatch Copy and Cut.
    const selection = root.ownerDocument.getSelection();
    if (selection && root.firstChild) {
      const range = root.ownerDocument.createRange();
      range.setStart(root.firstChild, 0);
      range.collapse(true);
      selection.removeAllRanges();
      selection.addRange(range);
    }
  }, [rootRef]);
  const focusWorkbook = useCallback(() => {
    if (mayFocusWorkbook() && !focusEditingDraft()) {
      focusGrid();
    }
  }, [focusEditingDraft, focusGrid, mayFocusWorkbook]);
  const ownsEditorFocus = useCallback(() => {
    const root = rootRef.current;
    const active = root?.ownerDocument.activeElement;
    return Boolean(
      root &&
        active?.closest(".ic-workbook-container") === root &&
        active.closest(".ic-editor-container"),
    );
  }, [rootRef]);
  const refreshWorkbook = useCallback(() => {
    if (
      workbookState.getEditingCell() &&
      !workbookState.syncEditingCell(model) &&
      ownsEditorFocus()
    ) {
      focusWorkbook();
    }
    setRedrawId((id) => id + 1);
  }, [focusWorkbook, model, ownsEditorFocus, workbookState]);

  const {
    entry: dialog,
    open: openDialog,
    close: closeDialog,
    getCurrent: getCurrentDialog,
  } = useModalState<WorkbookDialog & { model: Model }>();
  // A new token when the edit context changes invalidates work started before a
  // model change or a read-only interval, even if the same model returns.
  const editContext = useRef<{ model: Model; canEdit: boolean } | null>(null);
  useLayoutEffect(() => {
    const previous = editContext.current;
    // A new `workbookState` object alone is not a new edit context.
    if (previous?.model === model && previous.canEdit === canEdit) {
      return;
    }
    editContext.current = { model, canEdit };
    if (previous) {
      modalScope?.dismissActive();
    }
    // A copy stays on the clipboard across a model change (it can paste into
    // the new model), a cut does not.
    if ((previous && previous.model !== model) || !canEdit) {
      clearPendingCut();
    }
    if (previous && previous.model !== model) {
      if (workbookState.getEditingCell()) {
        refreshWorkbook();
      } else if (ownsEditorFocus()) {
        focusWorkbook();
      }
    }
  }, [
    canEdit,
    clearPendingCut,
    focusWorkbook,
    model,
    modalScope,
    ownsEditorFocus,
    refreshWorkbook,
    workbookState,
  ]);
  // The cut range lives in the state object, so a cut ends with it.
  useLayoutEffect(
    () => () => {
      if (lastClipboard.current?.cut) {
        lastClipboard.current = null;
      }
      workbookState.clearCutRange();
      workbookState.clearEditingCell();
    },
    [workbookState],
  );
  useLayoutEffect(
    () => () => {
      editContext.current = null;
      lastClipboard.current = null;
    },
    [],
  );

  const openWorkbookDialog = useCallback(
    (value: WorkbookDialog) => {
      if (editContext.current?.canEdit && editContext.current.model === model) {
        // An alert and its recovery prompt are steps in the same history action.
        const keepPreviousFocus =
          isHistoryDialog(value) && isHistoryDialog(getCurrentDialog()?.value);
        openDialog({ ...value, model }, { keepPreviousFocus });
      }
    },
    [getCurrentDialog, model, openDialog],
  );
  const showAlert = useCallback(
    (title: string, message: string, { history = false } = {}) => {
      openWorkbookDialog({ kind: "alert", title, message, history });
    },
    [openWorkbookDialog],
  );
  const activeDialog = canEdit && dialog?.value.model === model ? dialog : null;
  const dialogId = activeDialog?.id;
  const closeActiveDialog = () => closeDialog(dialogId);
  const canSubmitDialog = () =>
    dialogId !== undefined &&
    editContext.current?.canEdit &&
    editContext.current.model === model &&
    getCurrentDialog()?.id === dialogId;
  const activeAlert =
    activeDialog?.value.kind === "alert" ? activeDialog.value : null;
  const activeBlockedHistory =
    activeDialog?.value.kind === "blocked-history" ? activeDialog.value : null;
  const activeFormat = activeDialog?.value.kind === "number-format";
  const linkDialogCell =
    activeDialog?.value.kind === "link" ? activeDialog.value : null;
  // An older external WASM build cannot skip the exact failed replay.
  const canSkipBlockedHistory = typeof model.skipBlockedHistory === "function";

  const [isDrawerOpen, setDrawerOpen] = useState(false);
  const [drawerWidth, setDrawerWidth] = useState(DEFAULT_DRAWER_WIDTH);
  const [drawerType, setDrawerType] = useState<DrawerType>("namedRanges");

  const openDrawer = useCallback((type: DrawerType) => {
    setDrawerType(type);
    setDrawerOpen(true);
  }, []);

  const worksheets = model.getWorksheetsProperties();
  // An older WASM build cannot keep a draft on its cell: its cells are
  // read-only, while the rest of the workbook stays editable.
  const canEditCell = canEdit && canStartCellDrafts(model);
  const info = worksheets.map(
    ({ name, color, sheet_id, instance_id, state }: WorksheetProperties) => {
      return {
        name,
        color: model.resolveColor(color) || "var(--palette-common-white)",
        sheetId: sheet_id,
        instanceId: instance_id,
        state,
      };
    },
  );
  // Turning read-only drops an edit in progress the way Escape does: the view
  // returns to the edited cell's sheet, which the user may have left to pick
  // a reference. The disabled editor loses focus, so the workbook takes it
  // back unless focus has moved outside the workbook.
  useLayoutEffect(() => {
    if (canEdit || !workbookState.getEditingCell()) {
      return;
    }
    workbookState.cancelEditingCell(model);
    const root = rootRef.current;
    const active = root?.ownerDocument.activeElement;
    if (
      root &&
      (!active || active === root.ownerDocument.body || root.contains(active))
    ) {
      focusWorkbook();
    }
    setRedrawId((id) => id + 1);
  }, [canEdit, focusWorkbook, model, rootRef, workbookState]);
  const historyConflictMessage = (error: Error) => {
    const kind = "conflictKind" in error ? error.conflictKind : undefined;
    switch (kind) {
      case "merge-resync":
        return t("historyConflict.mergeResyncMessage");
      case "merge-restore":
        return t("historyConflict.mergeRestoreMessage");
      case "autofill":
        return t("historyConflict.autofillMessage");
      case "clipboard":
        return t("historyConflict.clipboardMessage");
      case "sheet-visibility":
        return t("historyConflict.sheetVisibilityMessage");
      default:
        return t("historyConflict.genericMessage");
    }
  };
  // A blocked merge, paste, autofill or sheet history entry opens the skip
  // dialog and never throws (a wasm build that cannot skip that exact entry
  // shows an alert instead). Other failures show an alert and are rethrown
  // when `rethrow` is set so a host application calling the imperative handle
  // learns of them.
  // Each of these dialogs replaces whatever dialog is open, and a later
  // successful call may close it (see `closesAfterReplay`).
  const replayHistory = (direction: "undo" | "redo", rethrow: boolean) => {
    const replayed = direction === "undo" ? model.canUndo() : model.canRedo();
    try {
      model[direction]();
      const current = getCurrentDialog();
      if (
        current?.value.model === model &&
        closesAfterReplay(current.value, replayed)
      ) {
        closeDialog(current.id);
      }
    } catch (error) {
      if (
        error instanceof Error &&
        error.name === "IronCalcMergeHistoryConflict"
      ) {
        if (canSkipBlockedHistory) {
          openWorkbookDialog({
            kind: "blocked-history",
            direction,
            error,
          });
        } else {
          showAlert(t("historyConflict.title"), historyConflictMessage(error), {
            history: true,
          });
        }
        return;
      }
      showAlert(
        direction === "undo" ? t("toolbar.undo") : t("toolbar.redo"),
        errorMessage(error),
        { history: true },
      );
      if (rethrow) {
        throw error;
      }
    } finally {
      refreshWorkbook();
    }
  };
  const onUndo = () => replayHistory("undo", false);
  const onRedo = () => replayHistory("redo", false);

  const updateRangeStyle = (stylePath: string, value: string) => {
    const {
      sheet,
      range: [rowStart, columnStart, rowEnd, columnEnd],
    } = model.getSelectedView();
    const row = Math.min(rowStart, rowEnd);
    const column = Math.min(columnStart, columnEnd);
    const range = {
      sheet,
      row,
      column,
      width: Math.abs(columnEnd - columnStart) + 1,
      height: Math.abs(rowEnd - rowStart) + 1,
    };
    model.updateRangeStyle(range, stylePath, value);
    setRedrawId((id) => id + 1);
  };

  const onToggleUnderline = (value: boolean) => {
    updateRangeStyle("font.u", `${value}`);
  };

  const onToggleItalic = (value: boolean) => {
    updateRangeStyle("font.i", `${value}`);
  };

  const onToggleBold = (value: boolean) => {
    updateRangeStyle("font.b", `${value}`);
  };

  const onToggleStrike = (value: boolean) => {
    updateRangeStyle("font.strike", `${value}`);
  };

  const onToggleHorizontalAlign = (value: string) => {
    updateRangeStyle("alignment.horizontal", value);
  };

  const onToggleVerticalAlign = (value: string) => {
    updateRangeStyle("alignment.vertical", value);
  };

  const onToggleWrapText = (value: boolean) => {
    updateRangeStyle("alignment.wrap_text", `${value}`);
  };

  // The selected area, normalized (row/column is the top-left corner)
  const getSelectedArea = () => {
    const {
      sheet,
      range: [rowStart, columnStart, rowEnd, columnEnd],
    } = model.getSelectedView();
    return {
      sheet,
      row: Math.min(rowStart, rowEnd),
      column: Math.min(columnStart, columnEnd),
      width: Math.abs(columnEnd - columnStart) + 1,
      height: Math.abs(rowEnd - rowStart) + 1,
    };
  };

  const selectionIntersectsMergedCells = () => {
    const area = getSelectedArea();
    return model
      .getMergedCells(area.sheet)
      .some(
        (m) =>
          m.row <= area.row + area.height - 1 &&
          m.row + m.height - 1 >= area.row &&
          m.column <= area.column + area.width - 1 &&
          m.column + m.width - 1 >= area.column,
      );
  };

  // The menu merges a selection of more than one cell (as a single merged
  // cell, centered, across or down) and unmerges a selection that intersects
  // merged cells.
  const onMergeCells = (operation: MergeCellsOperation) => {
    const area = getSelectedArea();
    try {
      switch (operation) {
        case "merge":
          model.mergeCells(area);
          break;
        case "merge_center":
          model.mergeCellsCenter(area);
          break;
        case "merge_across":
          model.mergeCellsAcross(area);
          break;
        case "merge_down":
          model.mergeCellsDown(area);
          break;
        case "unmerge":
          model.unmergeCells(area);
          break;
      }
    } catch (e) {
      if (`${e}`.includes("more than one cell has content")) {
        showAlert(
          t("error_dialog.error_merging_cells"),
          t("error_dialog.error_merging_cells_content"),
        );
      }
      // other failures (e.g. merging over an array formula) stay silent
    }
    setRedrawId((id) => id + 1);
  };

  // A rejected paste (e.g. it would partially cover a merged cell) gets a
  // dialog; the merged-cell case is localized, the rest show the raw error.
  const showPasteError = useCallback(
    (error: unknown) => {
      const message = errorMessage(error);
      showAlert(
        t("error_dialog.error_paste"),
        message.includes("merged cell")
          ? t("error_dialog.error_paste_merged")
          : message,
      );
    },
    [showAlert, t],
  );

  // The workbook's own copy or cut pastes with its formulas and styles, and
  // a cut moves its cells. Another IronCalc instance's copy pastes with its
  // formulas and styles too. Anything else, including a cut whose source has
  // changed, pastes as text.
  const pasteClipboardData = useCallback(
    (input: ClipboardInput): boolean => {
      const { text, copy } = input;
      const operation = lastClipboard.current;
      try {
        if (operation?.model === model && isOwnClipboard(input, operation)) {
          const sourceSheet = model
            .getWorksheetsProperties()
            .findIndex(
              (sheet) => sheet.instance_id === operation.sheetInstanceId,
            );
          if (sourceSheet >= 0) {
            if (!operation.cut) {
              model.pasteFromClipboard(
                sourceSheet,
                operation.data.range,
                operation.data.data,
                false,
              );
              setRedrawId((id) => id + 1);
              return true;
            }
            if (
              operation.cutSource &&
              typeof model.pasteCutFromClipboardIfCurrent === "function" &&
              model.pasteCutFromClipboardIfCurrent(
                sourceSheet,
                operation.data,
                operation.cutSource,
              )
            ) {
              clearPendingCut();
              setRedrawId((id) => id + 1);
              return true;
            }
          }

          clearPendingCut();
          lastClipboard.current = null;
          setRedrawId((id) => id + 1);
        }

        // A copy this build cannot read (false), or a WASM build without
        // portable paste, pastes as text.
        if (
          copy &&
          typeof model.pastePortableClipboard === "function" &&
          model.pastePortableClipboard(copy) !== false
        ) {
          clearPendingCut();
          setRedrawId((id) => id + 1);
          return true;
        }

        if (!text) {
          return false;
        }
        const {
          sheet,
          range: [rowStart, columnStart, rowEnd, columnEnd],
        } = model.getSelectedView();
        model.pasteCsvText(
          {
            sheet,
            row: Math.min(rowStart, rowEnd),
            column: Math.min(columnStart, columnEnd),
            width: Math.abs(columnEnd - columnStart) + 1,
            height: Math.abs(rowEnd - rowStart) + 1,
          },
          text,
        );
        clearPendingCut();
        setRedrawId((id) => id + 1);
      } catch (error) {
        showPasteError(error);
      }
      return true;
    },
    [clearPendingCut, model, showPasteError],
  );
  const pasteClipboardDataRef = useRef(pasteClipboardData);
  useLayoutEffect(() => {
    pasteClipboardDataRef.current = pasteClipboardData;
  }, [pasteClipboardData]);

  // Full-row and full-column selections can be neither merged nor unmerged.
  const getMergeCellsState = () => {
    const area = getSelectedArea();
    if (area.width >= LAST_COLUMN || area.height >= LAST_ROW) {
      return {
        canMerge: false,
        canMergeAcross: false,
        canMergeDown: false,
        canUnmerge: false,
      };
    }
    const canUnmerge = selectionIntersectsMergedCells();
    const canMerge = !canUnmerge && area.width * area.height > 1;
    return {
      canMerge,
      // merging across (down) merges each row (column) separately, so it
      // needs more than one column (row)
      canMergeAcross: canMerge && area.width > 1,
      canMergeDown: canMerge && area.height > 1,
      canUnmerge,
    };
  };

  const onTextColorPicked = (color: Color) => {
    updateRangeStyle("font.color", colorToParam(color));
  };

  const onFillColorPicked = (color: Color) => {
    updateRangeStyle("fill.color", colorToParam(color));
  };

  const onNumberFormatPicked = (numberFmt: string) => {
    updateRangeStyle("num_fmt", numberFmt);
  };

  const onIncreaseFontSize = (delta: number) => {
    updateRangeStyle("font.size_delta", `${delta}`);
  };

  const onSetFontSize = (size: number) => {
    updateRangeStyle("font.size", `${size}`);
  };

  const handlePaste = useCallback(async (): Promise<void> => {
    const context = editContext.current;
    const document = rootRef.current?.ownerDocument;
    if (!context?.canEdit || context.model !== model || !document) {
      return;
    }
    focusWorkbook();
    let data: ClipboardInput;
    try {
      const items = await navigator.clipboard.read();
      if (editContext.current !== context) {
        return;
      }
      data = await readToolbarClipboard(items, document);
    } catch {
      if (editContext.current !== context) {
        return;
      }
      try {
        // Only the text can be read here, which says nothing about where it
        // came from: identical text copied elsewhere must not paste this
        // workbook's formulas. So even the workbook's own copy pastes as its
        // displayed values (see TextOnlyToolbarPasteUsesCurrentText).
        data = {
          text: await navigator.clipboard.readText(),
          marker: null,
          table: null,
          copy: null,
        };
      } catch {
        if (editContext.current === context) {
          showAlert(
            t("error_dialog.error_paste"),
            t("error_dialog.error_clipboard_paste"),
          );
        }
        return;
      }
    }
    if (editContext.current === context) {
      pasteClipboardDataRef.current(data);
    }
  }, [focusWorkbook, model, rootRef, showAlert, t]);

  const handleCopy = (
    event: React.ClipboardEvent<HTMLDivElement>,
    cut: boolean,
  ): void => {
    event.preventDefault();
    event.stopPropagation();
    if (cut && !canEdit) {
      return;
    }
    clearPendingCut();
    const operation = writeWorkbookClipboard(event.clipboardData, model, cut);
    lastClipboard.current = operation;
    if (operation?.cut) {
      const [rowStart, columnStart, rowEnd, columnEnd] = operation.data.range;
      workbookState.setCutRange({
        model,
        sheetInstanceId: operation.sheetInstanceId,
        rowStart,
        columnStart,
        rowEnd,
        columnEnd,
      });
    }
    setRedrawId((id) => id + 1);
  };

  const onCopyStyles = () => {
    const {
      sheet,
      range: [rowStart, columnStart, rowEnd, columnEnd],
    } = model.getSelectedView();
    const row1 = Math.min(rowStart, rowEnd);
    const column1 = Math.min(columnStart, columnEnd);
    const row2 = Math.max(rowStart, rowEnd);
    const column2 = Math.max(columnStart, columnEnd);

    const styles = [];
    for (let row = row1; row <= row2; row++) {
      const styleRow = [];
      for (let column = column1; column <= column2; column++) {
        styleRow.push(model.getCellStyle(sheet, row, column).style);
      }
      styles.push(styleRow);
    }
    workbookState.setCopyStyles(styles);
    // FIXME: This is so that the cursor indicates there are styles to be pasted
    const el = rootRef.current?.getElementsByClassName(
      "ic-worksheet-sheet-container",
    )[0];
    if (el) {
      // Taken from lucide icons: <PaintRoller /> and rotated.
      const svg = `<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" class="lucide lucide-paint-roller" style="transform:rotate(-8deg)"><rect width="16" height="6" x="2" y="2" rx="2"></rect><path d="M10 16v-2a2 2 0 0 1 2-2h8a2 2 0 0 0 2-2V7a2 2 0 0 0-2-2h-2"></path><rect width="4" height="6" x="8" y="16" rx="1"></rect></svg>`;
      (el as HTMLElement).style.cursor =
        `url('data:image/svg+xml;utf8,${encodeURIComponent(svg)}'), auto`;
    }
  };

  const fmtSettings = model.getFmtSettings();
  const themesRef = useRef<IronCalcTheme[] | null>(null);
  if (themesRef.current === null) {
    themesRef.current = getThemeList();
  }
  const themes = themesRef.current ?? [];

  const handleThemePicked = (theme: IronCalcTheme) => {
    model.setTheme(theme);
    setRedrawId((id) => id + 1);
  };

  // Wraps a mutating action so it is a no-op when the workbook is read-only
  const whenEditable =
    <A extends unknown[]>(action: (...args: A) => void) =>
    (...args: A): void => {
      if (canEdit) {
        action(...args);
      }
    };

  // Toggles a boolean font property of the selection, based on the style of
  // the selected cell (the one the toolbar displays)
  const toggleFontProperty = (
    property: "b" | "i" | "u" | "strike",
    apply: (value: boolean) => void,
  ) => {
    const { sheet, row, column } = model.getSelectedView();
    const value = model.getCellStyle(sheet, row, column).style.font[property];
    apply(!value);
  };

  // Runs an insert on the model, showing a dialog if it fails (for instance
  // when it would split a merged cell)
  const insertRowsOrColumns = (
    insert: () => void,
    what: "rows" | "columns",
  ) => {
    try {
      insert();
    } catch {
      const title = t(`error_dialog.error_inserting_${what}`);
      showAlert(title, title);
    }
    refreshWorkbook();
  };

  const runClipboardCommand = (command: "copy" | "cut") => {
    const root = rootRef.current;
    if (!root || !mayFocusWorkbook()) {
      return;
    }
    const draft = workbookState.getEditingCell();
    const editor = draftEditor(draft);
    const selection = editor && {
      start: editor.selectionStart,
      end: editor.selectionEnd,
      direction: editor.selectionDirection,
    };
    try {
      workbookState.runGridClipboardCommand(command, () => {
        focusGrid();
        // Cut writes the clipboard and marks a pending move. WebKit skips
        // native Cut for a grid selection, so use Copy to transport both.
        root.ownerDocument.execCommand("copy");
      });
    } finally {
      if (
        draft &&
        draft === workbookState.getEditingCell() &&
        focusEditingDraft()
      ) {
        if (editor && selection) {
          editor.setSelectionRange(
            selection.start,
            selection.end,
            selection.direction,
          );
        }
      }
    }
  };

  // The one implementation behind the toolbar, the keyboard shortcuts and the
  // host application (through the imperative handle)
  const actions: WorkbookActions = {
    refresh: refreshWorkbook,
    undo: whenEditable(() => replayHistory("undo", true)),
    redo: whenEditable(() => replayHistory("redo", true)),
    // Copy and cut go through the browser's clipboard events handled by the
    // root element below, so the workbook needs the focus and a selection
    copy: () => runClipboardCommand("copy"),
    cut: whenEditable(() => runClipboardCommand("cut")),
    paste: whenEditable(() => {
      handlePaste();
    }),
    toggleBold: whenEditable(() => toggleFontProperty("b", onToggleBold)),
    toggleItalic: whenEditable(() => toggleFontProperty("i", onToggleItalic)),
    toggleUnderline: whenEditable(() =>
      toggleFontProperty("u", onToggleUnderline),
    ),
    toggleStrikethrough: whenEditable(() =>
      toggleFontProperty("strike", onToggleStrike),
    ),
    setHorizontalAlignment: whenEditable(onToggleHorizontalAlign),
    setVerticalAlignment: whenEditable(onToggleVerticalAlign),
    setWrapText: whenEditable(onToggleWrapText),
    setNumberFormat: whenEditable(onNumberFormatPicked),
    setFontSize: whenEditable(onSetFontSize),
    increaseFontSize: whenEditable(onIncreaseFontSize),
    clearFormatting: whenEditable(() => {
      const {
        sheet,
        range: [rowStart, columnStart, rowEnd, columnEnd],
      } = model.getSelectedView();
      model.rangeClearFormatting(
        sheet,
        rowStart,
        columnStart,
        rowEnd,
        columnEnd,
      );
      setRedrawId((id) => id + 1);
    }),
    insertRowsAbove: whenEditable(() => {
      const { sheet, row, height } = getSelectedArea();
      insertRowsOrColumns(() => model.insertRows(sheet, row, height), "rows");
    }),
    insertRowsBelow: whenEditable(() => {
      const { sheet, row, height } = getSelectedArea();
      insertRowsOrColumns(
        () => model.insertRows(sheet, row + height, height),
        "rows",
      );
    }),
    insertColumnsLeft: whenEditable(() => {
      const { sheet, column, width } = getSelectedArea();
      insertRowsOrColumns(
        () => model.insertColumns(sheet, column, width),
        "columns",
      );
    }),
    insertColumnsRight: whenEditable(() => {
      const { sheet, column, width } = getSelectedArea();
      insertRowsOrColumns(
        () => model.insertColumns(sheet, column + width, width),
        "columns",
      );
    }),
    openConditionalFormatting: whenEditable(() => {
      openDrawer("conditionalFormatting");
    }),
    openNamedRanges: whenEditable(() => {
      openDrawer("namedRanges");
    }),
    openNamedFunctions: whenEditable(() => {
      openDrawer("namedFunctions");
    }),
    openThemes: whenEditable(() => {
      openDrawer("themes");
    }),
    openNamedStyles: whenEditable(() => {
      openDrawer("namedStyles");
    }),
    mergeCells: whenEditable(onMergeCells),
    getMergeCellsState,
    openCustomNumberFormat: whenEditable(() => {
      if (getCurrentDialog()?.value.kind !== "number-format") {
        openWorkbookDialog({ kind: "number-format" });
      }
    }),
    openLinkDialog: whenEditable(() => {
      const { sheet, row, column } = model.getSelectedView();
      openLinkDialog(sheet, row, column);
    }),
    downloadSelectionAsPng: () => {
      // creates a new canvas element in the visible part of the the selected area
      const worksheetCanvas = worksheetRef.current?.getCanvas();
      if (!worksheetCanvas) {
        return;
      }
      const {
        range: [rowStart, columnStart, rowEnd, columnEnd],
      } = model.getSelectedView();
      // NB: cells outside of the displayed area are not rendered
      // I think the only reasonable way to do this would be server side.
      let [x, y] = worksheetCanvas.getCoordinatesByCell(rowStart, columnStart);
      const [x1, y1] = worksheetCanvas.getCoordinatesByCell(
        rowEnd + 1,
        columnEnd + 1,
      );
      const ratio = worksheetCanvas.backingScale();
      const width = (x1 - x) * ratio;
      const height = (y1 - y) * ratio;
      x *= ratio;
      y *= ratio;

      const capturedCanvas = document.createElement("canvas");
      capturedCanvas.width = width;
      capturedCanvas.height = height;
      const ctx = capturedCanvas.getContext("2d");
      if (!ctx) {
        return;
      }

      ctx.drawImage(
        worksheetCanvas.canvas,
        x,
        y,
        width,
        height,
        0,
        0,
        width,
        height,
      );

      const downloadLink = document.createElement("a");
      downloadLink.href = capturedCanvas.toDataURL("image/png");
      downloadLink.download = "ironcalc.png";
      downloadLink.click();
    },
    setZoom: (zoom: number): void => {
      workbookState.setZoom(zoom);
      setRedrawId((id) => id + 1);
    },
    zoomIn: (): void => {
      workbookState.setZoom(zoomInLevel(workbookState.getZoom()));
      setRedrawId((id) => id + 1);
    },
    zoomOut: (): void => {
      workbookState.setZoom(zoomOutLevel(workbookState.getZoom()));
      setRedrawId((id) => id + 1);
    },
    getFocusCell: () => workbookState.getFocusCell(),
    setFocusCell: (on: boolean): void => {
      workbookState.setFocusCell(on);
      setRedrawId((id) => id + 1);
    },
  };

  useImperativeHandle(ref, () => actions);

  // FIXME: I *think* we should have only one on onKeyPressed function that goes to
  // the Rust backend
  const { onKeyDown } = useKeyboardNavigation({
    canEdit,
    canEditCell,
    onCellsDeleted: (): void => {
      const {
        sheet,
        range: [rowStart, columnStart, rowEnd, columnEnd],
      } = model.getSelectedView();
      const row = Math.min(rowStart, rowEnd);
      const column = Math.min(columnStart, columnEnd);

      const width = Math.abs(columnEnd - columnStart);
      const height = Math.abs(rowEnd - rowStart);
      try {
        model.rangeClearContents(
          sheet,
          row,
          column,
          row + height,
          column + width,
        );
      } catch (e) {
        showAlert(t("error_dialog.error_deleting_cells"), errorMessage(e));
      }
      setRedrawId((id) => id + 1);
    },
    onExpandAreaSelectedKeyboard: (
      key: "ArrowRight" | "ArrowLeft" | "ArrowUp" | "ArrowDown",
    ): void => {
      model.onExpandSelectedRange(key);
      setRedrawId((id) => id + 1);
    },
    onEditKeyPressStart: (initText: string): void => {
      // Never start an edit over an open draft
      if (focusEditingDraft()) {
        return;
      }
      const { sheet, row, column } = model.getSelectedView();
      const { width: editorWidth, height: editorHeight } = getEditorSize(
        model,
        sheet,
        row,
        column,
      );
      workbookState.startEditingCell(model, {
        sheet,
        row,
        column,
        text: initText,
        cursorStart: initText.length,
        cursorEnd: initText.length,
        focus: "cell",
        activeRanges: [],
        mode: "accept",
        editorWidth,
        editorHeight,
      });
      setRedrawId((id) => id + 1);
    },
    onCellEditStart: (): void => {
      // User presses F2, we start editing at the end of the text
      if (focusEditingDraft()) {
        return;
      }
      const { sheet, row, column } = model.getSelectedView();
      const text = model.getCellContent(sheet, row, column);
      const { width: editorWidth, height: editorHeight } = getEditorSize(
        model,
        sheet,
        row,
        column,
      );
      workbookState.startEditingCell(model, {
        sheet,
        row,
        column,
        text,
        cursorStart: text.length,
        cursorEnd: text.length,
        focus: "cell",
        activeRanges: [],
        mode: "edit",
        editorWidth,
        editorHeight,
      });
      setRedrawId((id) => id + 1);
    },
    onBold: actions.toggleBold,
    onItalic: actions.toggleItalic,
    onUnderline: actions.toggleUnderline,
    onInsertLink: actions.openLinkDialog,
    onNavigationToEdge: (direction: NavigationKey): void => {
      model.onNavigateToEdgeInDirection(direction);
      setRedrawId((id) => id + 1);
    },
    onExpandAreaSelectedToEdge: (
      key: "ArrowRight" | "ArrowLeft" | "ArrowUp" | "ArrowDown",
    ): void => {
      model.onExpandSelectedRangeToEdge(key);
      setRedrawId((id) => id + 1);
    },
    onNavigateToSheetCorner: (end: boolean, extend: boolean): void => {
      model.onNavigateToSheetCorner(end, extend);
      setRedrawId((id) => id + 1);
    },
    onPageDown: (): void => {
      model.onPageDown();
      setRedrawId((id) => id + 1);
    },
    onPageUp: (): void => {
      model.onPageUp();
      setRedrawId((id) => id + 1);
    },
    onArrowDown: (): void => {
      model.onArrowDown();
      setRedrawId((id) => id + 1);
    },
    onArrowUp: (): void => {
      model.onArrowUp();
      setRedrawId((id) => id + 1);
    },
    onArrowLeft: (): void => {
      model.onArrowLeft();
      setRedrawId((id) => id + 1);
    },
    onArrowRight: (): void => {
      model.onArrowRight();
      setRedrawId((id) => id + 1);
    },
    onKeyHome: (): void => {
      const cell = model.getSelectedCell();
      model.setSelectedCell(cell[1], 1);
      setRedrawId((id) => id + 1);
    },
    onKeyEnd: (): void => {
      const cell = model.getSelectedCell();
      model.setSelectedCell(cell[1], LAST_COLUMN);
      setRedrawId((id) => id + 1);
    },
    onUndo: whenEditable(onUndo),
    onRedo: whenEditable(onRedo),
    onNextSheet: (): void => {
      const nextSheet = model.getSelectedSheet() + 1;
      if (nextSheet >= model.getWorksheetsProperties().length) {
        model.setSelectedSheet(0);
      } else {
        model.setSelectedSheet(nextSheet);
      }
    },
    onPreviousSheet: (): void => {
      const nextSheet = model.getSelectedSheet() - 1;
      if (nextSheet < 0) {
        model.setSelectedSheet(model.getWorksheetsProperties().length - 1);
      } else {
        model.setSelectedSheet(nextSheet);
      }
    },
    onEscape: (): void => {
      clearPendingCut();
      workbookState.setCopyStyles(null);
      const el = rootRef.current?.getElementsByClassName(
        "ic-worksheet-sheet-container",
      )[0];
      if (el) {
        (el as HTMLElement).style.cursor = "auto";
      }
      setRedrawId((id) => id + 1);
    },
    onSelectColumn: (): void => {
      const { column } = model.getSelectedView();
      model.setSelectedRange(1, column, LAST_ROW, column);
      setRedrawId((id) => id + 1);
    },
    onSelectRow: (): void => {
      const { row } = model.getSelectedView();
      model.setSelectedRange(row, 1, row, LAST_COLUMN);
      setRedrawId((id) => id + 1);
    },
    onZoomIn: actions.zoomIn,
    onZoomOut: actions.zoomOut,
    onZoomReset: (): void => actions.setZoom(100),
    root: rootRef,
  });

  // Restore grid focus if it was lost during rendering. Keep focus on an
  // active control, including the trigger a closing dialog just restored.
  useEffect(() => {
    const root = rootRef.current;
    if (!root || workbookState.getEditingCell()) {
      return;
    }
    const document = root.ownerDocument;
    const active = document.activeElement;
    if (active && active !== document.body && active !== root) {
      return;
    }
    focusWorkbook();
  });

  const cellAddress = useCallback(() => {
    const {
      row,
      column,
      range: [rowStart, columnStart, rowEnd, columnEnd],
    } = model.getSelectedView();
    return getCellAddress(
      { rowStart, rowEnd, columnStart, columnEnd },
      { row, column },
    );
  }, [model]);

  // Returns the formula bar value and whether it can be edited
  // (false for array formulas)
  const getFormulaValue = (): [string, boolean] => {
    const cell = workbookState.getEditingCell();
    if (canEdit && cell) {
      return [workbookState.getEditingText(), true];
    }
    const { sheet, row, column } = model.getSelectedView();
    const arrayStructure = model.getCellArrayStructure(sheet, row, column);
    if (arrayStructure === "SingleCell") {
      // single cell
    } else if ("DynamicAnchor" in arrayStructure) {
      // Anchor of a dynamic array
    } else if ("DynamicChild" in arrayStructure) {
      // Child of a dynamic array
    } else if ("ArrayAnchor" in arrayStructure) {
      return [`{${model.getCellContent(sheet, row, column)}}`, false];
    } else if ("ArrayChild" in arrayStructure) {
      const array = arrayStructure.ArrayChild;
      return [`{${model.getCellContent(sheet, array[0], array[1])}}`, false];
    }
    return [model.getCellContent(sheet, row, column), true];
  };

  const [formulaValue, canEditFormula] = getFormulaValue();

  const getCellStyle = useCallback(() => {
    const { sheet, row, column } = model.getSelectedView();
    return model.getCellStyle(sheet, row, column).style;
  }, [model]);

  const style = getCellStyle();
  const currentTheme = model.getTheme();

  const openLinkDialog = (sheet: number, row: number, column: number): void => {
    const current = getCurrentDialog()?.value;
    if (
      current?.kind === "link" &&
      current.sheet === sheet &&
      current.row === row &&
      current.column === column
    ) {
      return;
    }
    openWorkbookDialog({ kind: "link", sheet, row, column });
  };

  const onSaveLink = (link: Link, label: string): void => {
    if (!linkDialogCell || !canSubmitDialog()) {
      return;
    }
    const { sheet, row, column } = linkDialogCell;
    // The cell content is the displayed text of the link. If the label is
    // empty, fall back to the link target/location (for emails, just the
    // address without the mailto parameters).
    const text =
      label.trim() ||
      (link.type === "External"
        ? link.target.replace(/^mailto:/, "").split("?")[0]
        : link.location);
    // Sets the link, the cell content and (for new links) the link style
    // in a single undo step.
    model.setCellLink(sheet, row, column, link, text);
    setRedrawId((id) => id + 1);
  };

  const onDeleteLink = (): void => {
    if (!linkDialogCell || !canSubmitDialog()) {
      return;
    }
    const { sheet, row, column } = linkDialogCell;
    model.deleteCellLink(sheet, row, column);
    setRedrawId((id) => id + 1);
  };

  return (
    // biome-ignore lint/a11y/noStaticElementInteractions: This div needs to be focusable to handle keyboard events for the workbook
    <div
      className={`ic-workbook-container${canEdit ? "" : " ic-workbook-container--readonly"}`}
      ref={rootRef}
      onKeyDown={onKeyDown}
      onFocus={(event) => {
        // Clicking the workbook's chrome or tabbing into it focuses the root
        if (
          event.target === event.currentTarget &&
          workbookState.getGridClipboardCommand() === null
        ) {
          focusEditingDraft();
        }
      }}
      // biome-ignore lint/a11y/noNoninteractiveTabindex: This div needs to be focusable to handle keyboard events for the workbook
      tabIndex={0}
      onClick={(event: React.MouseEvent) => {
        if (!workbookState.getEditingCell()) {
          focusWorkbook();
        } else {
          event.stopPropagation();
        }
      }}
      onPaste={(event) => {
        if (
          !canEdit ||
          pasteClipboardData(
            readNativeClipboard(
              event.clipboardData,
              event.currentTarget.ownerDocument,
            ),
          )
        ) {
          event.preventDefault();
          event.stopPropagation();
        }
      }}
      onCopy={(event) =>
        handleCopy(event, workbookState.getGridClipboardCommand() === "cut")
      }
      onCut={(event) => handleCopy(event, true)}
    >
      {canEdit && (
        <Toolbar
          canUndo={model.canUndo()}
          canRedo={model.canRedo()}
          onRedo={onRedo}
          onUndo={onUndo}
          onToggleUnderline={onToggleUnderline}
          onToggleBold={onToggleBold}
          onToggleItalic={onToggleItalic}
          onToggleStrike={onToggleStrike}
          onToggleHorizontalAlign={onToggleHorizontalAlign}
          onToggleVerticalAlign={onToggleVerticalAlign}
          onToggleWrapText={onToggleWrapText}
          onCopyStyles={onCopyStyles}
          onTextColorPicked={onTextColorPicked}
          onFillColorPicked={onFillColorPicked}
          onNumberFormatPicked={onNumberFormatPicked}
          onClearFormatting={actions.clearFormatting}
          onIncreaseFontSize={actions.increaseFontSize}
          onSetFontSize={actions.setFontSize}
          onDownloadPNG={actions.downloadSelectionAsPng}
          zoom={workbookState.getZoom()}
          onZoomIn={actions.zoomIn}
          onZoomOut={actions.zoomOut}
          onSetZoom={actions.setZoom}
          onBorderChanged={(border: BorderOptions): void => {
            const {
              sheet,
              range: [rowStart, columnStart, rowEnd, columnEnd],
            } = model.getSelectedView();
            const row = Math.min(rowStart, rowEnd);
            const column = Math.min(columnStart, columnEnd);

            const width = Math.abs(columnEnd - columnStart) + 1;
            const height = Math.abs(rowEnd - rowStart) + 1;
            const borderArea = {
              type: border.border,
              item: border,
            };
            model.setAreaWithBorder(
              { sheet, row, column, width, height },
              borderArea,
            );
            setRedrawId((id) => id + 1);
          }}
          fillColor={style.fill.color}
          fontColor={style.font.color}
          fontSize={style.font.sz}
          bold={style.font.b}
          underline={style.font.u}
          italic={style.font.i}
          strike={style.font.strike}
          horizontalAlign={
            style.alignment ? style.alignment.horizontal : "general"
          }
          verticalAlign={
            style.alignment?.vertical ? style.alignment.vertical : "bottom"
          }
          wrapText={style.alignment?.wrap_text || false}
          mergeCellsState={actions.getMergeCellsState()}
          onMergeCells={actions.mergeCells}
          canEdit={true}
          numFmt={style.num_fmt}
          showGridLines={model.getShowGridLines(model.getSelectedSheet())}
          onToggleShowGridLines={(show) => {
            const sheet = model.getSelectedSheet();
            model.setShowGridLines(sheet, show);
            setRedrawId((id) => id + 1);
          }}
          focusCell={actions.getFocusCell()}
          onToggleFocusCell={actions.setFocusCell}
          formatOptions={fmtSettings}
          onOpenConditionalFormatting={() =>
            openDrawer("conditionalFormatting")
          }
          isConditionalFormattingOpen={
            isDrawerOpen && drawerType === "conditionalFormatting"
          }
          onOpenNamedStyles={actions.openNamedStyles}
          isNamedStylesOpen={isDrawerOpen && drawerType === "namedStyles"}
          onOpenNamedFunctions={actions.openNamedFunctions}
          isNamedFunctionsOpen={isDrawerOpen && drawerType === "namedFunctions"}
          onOpenLinkDialog={actions.openLinkDialog}
          themes={themes}
          currentTheme={currentTheme}
          onThemePicked={handleThemePicked}
          onOpenThemes={actions.openThemes}
        />
      )}
      <div
        className="ic-workbook-worksheet-area-left"
        style={{
          width: isDrawerOpen ? `calc(100% - ${drawerWidth}px)` : "100%",
        }}
      >
        <FormulaBar
          cellAddress={cellAddress()}
          formulaValue={formulaValue}
          onChange={() => {
            setRedrawId((id) => id + 1);
            focusWorkbook();
          }}
          onTextUpdated={() => {
            setRedrawId((id) => id + 1);
          }}
          model={model}
          workbookState={workbookState}
          openDrawer={actions.openNamedRanges}
          canEdit={canEdit}
          canEditCell={canEditCell && canEditFormula}
        />
        <Worksheet
          model={model}
          workbookState={workbookState}
          refresh={refreshWorkbook}
          ref={worksheetRef}
          canEdit={canEdit}
          canEditCell={canEditCell && canEditFormula}
          actions={actions}
          onEditLink={
            canEdit
              ? (row: number, column: number): void => {
                  openLinkDialog(model.getSelectedSheet(), row, column);
                }
              : undefined
          }
          onDeleteLink={
            canEdit
              ? (row: number, column: number): void => {
                  model.deleteCellLink(model.getSelectedSheet(), row, column);
                  setRedrawId((id) => id + 1);
                }
              : undefined
          }
        />

        <SheetTabBar
          canEdit={canEdit}
          sheets={info}
          selectedIndex={model.getSelectedSheet()}
          workbookState={workbookState}
          onSheetSelected={(sheet: number): void => {
            if (info[sheet].state !== "visible") {
              model.unhideSheet(sheet);
            }
            model.setSelectedSheet(sheet);
            // The tab stops its click from reaching the workbook, which would
            // focus the grid. While a formula is edited the editor keeps the
            // focus, to insert a reference to the selected sheet.
            if (!workbookState.getEditingCell()) {
              focusWorkbook();
            }
            refreshWorkbook();
          }}
          onAddBlankSheet={(): void => {
            model.newSheet();
            refreshWorkbook();
          }}
          onSheetColorChanged={(color: Color): void => {
            try {
              model.setSheetColor(model.getSelectedSheet(), color);
              setRedrawId((value) => value + 1);
            } catch (e) {
              // TODO: Show a proper modal dialog
              alert(`${e}`);
            }
          }}
          onSheetRenamed={(name: string): void => {
            try {
              model.renameSheet(model.getSelectedSheet(), name);
              refreshWorkbook();
            } catch (e) {
              // TODO: Show a proper modal dialog
              alert(`${e}`);
            }
          }}
          onSheetDeleted={(instanceId): void => {
            if (
              !editContext.current?.canEdit ||
              editContext.current.model !== model
            ) {
              return;
            }
            const sheets = model.getWorksheetsProperties();
            const index = sheets.findIndex(
              (sheet) =>
                sheet.instance_id === instanceId && sheet.state === "visible",
            );
            if (
              index === -1 ||
              !sheets.some(
                (sheet, i) => i !== index && sheet.state === "visible",
              )
            ) {
              return;
            }
            model.deleteSheet(index);
            refreshWorkbook();
          }}
          onSheetDuplicated={(): void => {
            try {
              const selectedSheet = model.getSelectedSheet();
              model.duplicateSheet(selectedSheet);
              refreshWorkbook();
            } catch (e) {
              // TODO: Show a proper modal dialog
              alert(`${e}`);
            }
          }}
          onHideSheet={(): void => {
            const selectedSheet = model.getSelectedSheet();
            model.hideSheet(selectedSheet);
            refreshWorkbook();
          }}
          onMoveSheet={(fromIndex: number, toIndex: number): void => {
            model.moveSheet(fromIndex, toIndex);
            refreshWorkbook();
          }}
          onOpenSettings={() => {
            openDrawer("settings");
          }}
          model={model}
        />
      </div>
      <RightDrawer
        isOpen={isDrawerOpen}
        onClose={() => setDrawerOpen(false)}
        width={drawerWidth}
        onWidthChange={setDrawerWidth}
        model={model}
        onUpdate={() => {
          setRedrawId((id) => id + 1);
        }}
        getSelectedArea={() => {
          const worksheetNames = model
            .getWorksheetsProperties()
            .map((s) => s.name);
          const selectedView = model.getSelectedView();
          return getFullRangeToString(selectedView, worksheetNames);
        }}
        drawerType={drawerType}
        themes={themes}
        currentTheme={model.getTheme()}
        onThemePicked={handleThemePicked}
        customStyles={(() => {
          const builtinNames = new Set(
            model.getBuiltinNamedStyles().map((s) => s.name.toLowerCase()),
          );
          return model
            .getNamedStyleList()
            .filter((name) => !builtinNames.has(name.toLowerCase()))
            .map((name) => ({ name, style: model.getNamedStyle(name) }));
        })()}
        builtinStyles={model.getBuiltinNamedStyles()}
        formatOptions={fmtSettings}
        onApplyNamedStyle={(name) => {
          model.onApplyNamedStyle(name);
          setRedrawId((id) => id + 1);
        }}
        onAddNamedStyle={(payload): SaveError => {
          try {
            model.createNamedStyle(
              payload.name,
              payload.style,
              payload.includes,
            );
            setRedrawId((id) => id + 1);
            return { nameError: "" };
          } catch (e) {
            return { nameError: errorMessage(e) };
          }
        }}
        onUpdateNamedStyle={(originalName, payload): SaveError => {
          try {
            model.updateNamedStyle(
              originalName,
              payload.name,
              payload.style,
              payload.includes,
            );
            setRedrawId((id) => id + 1);
            return { nameError: "" };
          } catch (e) {
            return { nameError: errorMessage(e) };
          }
        }}
        onDeleteNamedStyle={(name) => {
          model.deleteNamedStyle(name);
          setRedrawId((id) => id + 1);
        }}
        initialLocale={model.getLocale()}
        initialTimezone={model.getTimezone()}
        initialLanguage={model.getLanguage()}
        onSettingsSave={(
          locale,
          timezone,
          language,
          dateSystem,
          focusOnOpen,
        ) => {
          // Locale, timezone and language are validated before any of them
          // changes the workbook; the rest is applied once they are saved.
          const redraw = () => setRedrawId((id) => id + 1);
          const result = saveAndRedrawRegionalSettings(
            model,
            locale,
            timezone,
            language,
            redraw,
          );
          if (result.error !== null) {
            return result;
          }
          const dateSystemBefore = model.getDateSystem();
          const error = applyFollowingSettings(() => {
            model.setDateSystem(dateSystem);
            if (focusOnOpen) {
              model.setFocusOnOpen(
                focusOnOpen.sheet,
                focusOnOpen.row,
                focusOnOpen.column,
              );
            } else {
              model.clearFocusOnOpen();
            }
          });
          redraw();
          return {
            error,
            changed:
              result.changed || model.getDateSystem() !== dateSystemBefore,
          };
        }}
      />
      <Alert
        dialogKey={activeAlert ? dialogId : undefined}
        open={activeAlert !== null}
        onClose={closeActiveDialog}
        title={activeAlert?.title ?? ""}
        message={activeAlert?.message ?? ""}
        confirmLabel={t("common.ok")}
        closeLabel={t("common.close")}
      />
      <Confirm
        dialogKey={activeBlockedHistory ? dialogId : undefined}
        open={activeBlockedHistory !== null}
        onClose={closeActiveDialog}
        onConfirm={() => {
          if (!activeBlockedHistory || !canSubmitDialog()) {
            return;
          }
          const skipped = model.skipBlockedHistory(activeBlockedHistory.error);
          if (!skipped) {
            // This alert replaces the prompt, so the prompt's own close that
            // follows leaves it open.
            showAlert(
              t("historyConflict.keptTitle"),
              t("historyConflict.keptMessage"),
              { history: true },
            );
          }
          refreshWorkbook();
        }}
        title={t("historyConflict.title")}
        message={
          activeBlockedHistory && (
            <>
              <p>{historyConflictMessage(activeBlockedHistory.error)}</p>
              <p>
                {activeBlockedHistory.direction === "redo"
                  ? t("historyConflict.redoMessage")
                  : t("historyConflict.undoMessage")}
              </p>
            </>
          )
        }
        confirmLabel={
          activeBlockedHistory?.direction === "redo"
            ? t("historyConflict.skipRedo")
            : t("historyConflict.skipUndo")
        }
        cancelLabel={t("common.cancel")}
        closeLabel={t("common.close")}
        focusCancel
      />
      <FormatPicker
        open={activeFormat}
        onClose={closeActiveDialog}
        numFmt={style.num_fmt}
        onChange={(numberFormat) => {
          if (canSubmitDialog()) {
            onNumberFormatPicked(numberFormat);
          }
        }}
      />
      {linkDialogCell && (
        <LinkDialog
          key={dialogId}
          open
          onClose={closeActiveDialog}
          sheetNames={worksheets.map((sheet) => sheet.name)}
          selectedSheetName={
            worksheets[linkDialogCell.sheet]?.name ?? worksheets[0]?.name ?? ""
          }
          initialLink={
            model.getCellLink(
              linkDialogCell.sheet,
              linkDialogCell.row,
              linkDialogCell.column,
            ) ?? null
          }
          initialLabel={model.getFormattedCellValue(
            linkDialogCell.sheet,
            linkDialogCell.row,
            linkDialogCell.column,
          )}
          onSave={onSaveLink}
          onDelete={onDeleteLink}
        />
      )}
    </div>
  );
};

const WorkbookWithRef = forwardRef(Workbook);

export default forwardRef<WorkbookActions, WorkbookProperties>(
  function ScopedWorkbook(props, ref) {
    const rootRef = useRef<HTMLDivElement | null>(null);
    const [modalScope] = useState(() =>
      createModalScope(() => rootRef.current),
    );

    return (
      <ModalScopeContext.Provider value={modalScope}>
        <WorkbookWithRef {...props} ref={ref} rootRef={rootRef} />
      </ModalScopeContext.Provider>
    );
  },
);
