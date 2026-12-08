// This is the cell editor for IronCalc
// It is also the single most difficult part of the UX. It is based on an idea of the
// celebrated Polish developer Mateusz Kopec.
// There is a hidden texarea and we only show the caret. What we see is a div with the same text content
// but in HTML so we can have different colors.
// Some keystrokes have different behaviour than a raw HTML text area.
// For those cases we capture the keydown event and stop its propagation.
// As the editor changes content we need to propagate those changes so the spreadsheet can
// mark with colors the active ranges or update the formula in the formula bar
//
// Events outside the editor might influence the editor
// 1. Clicking on a different cell:
//    * might either terminate the editing
//    * or add the external cell to the formula
// 2. Clicking on a sheet tab would open the new sheet or terminate editing
// 3. Clicking somewhere else will finish editing
//
// Keyboard navigation is also fairly complex. For instance RightArrow might:
// 1. End editing and navigate to the cell on the right
// 2. Move the cursor to the right
// 3. Insert in the formula the cell name on the right

// You can either be editing a formula or content.
// When editing content (behaviour is common to Excel and Google Sheets):
// * If you start editing by typing you are in *accept* mode
// * If you start editing by F2 you are in *cruise* mode
// * If you start editing by double click you are in *cruise* mode
// In Google Sheets "Enter" starts editing and puts you in *cruise* mode. We do not do that
// Once you are in cruise mode it is not possible to switch to accept mode
// The only way to go from accept mode to cruise mode is clicking in the content somewhere

// When editing a formula.
// In Google Sheets you are either in insert mode or cruise mode.
// You can get back to accept mode if you delete the whole formula
// In Excel you can be either in insert or accept but if you click in the formula body
// you switch to cruise mode. Once in cruise mode you can go to insert mode by selecting a range.
// Then you are back in accept/insert modes

import type { Model } from "@ironcalc/wasm";
import {
  type CSSProperties,
  type KeyboardEvent as ReactKeyboardEvent,
  useCallback,
  useEffect,
  useRef,
  useState,
} from "react";
import { useTranslation } from "react-i18next";
import { FormulaHelper } from "../FormulaHelper/FormulaHelper";
import {
  applyListCompletion,
  getCompletion,
} from "../FormulaHelper/formulaCompletion";
import { Alert } from "../Modal";
import { useModalState } from "../Modal/useModalState";
import { errorMessage } from "../util";
import { useMenuPosition } from "../utils/useMenuPosition";
import type { WorkbookState } from "../workbookState";
import { rebaseEditorInput } from "./rebaseInput";
import useKeyDown from "./useKeyDown";
import getFormulaHTML from "./util";
import "./editor.css";
import { createAnchoredPortal } from "../createAnchoredPortal";

const commonCSS: CSSProperties = {
  fontWeight: "inherit",
  fontFamily: "inherit",
  fontSize: "inherit",
  position: "absolute",
  left: 0,
  top: 0,
  whiteSpace: "pre",
  width: "100%",
  padding: 0,
  lineHeight: "22px",
};

const caretColor = "var(--palette-primary-main)";

interface EditorOptions {
  originalText: string;
  onEditEnd: () => void;
  onTextUpdated: () => void;
  model: Model;
  workbookState: WorkbookState;
  type: "cell" | "formula-bar";
  canEdit: boolean;
}

const Editor = (options: EditorOptions) => {
  const {
    canEdit,
    model,
    onEditEnd,
    onTextUpdated,
    originalText,
    workbookState,
    type,
  } = options;

  const { t } = useTranslation();
  const [text, setText] = useState(originalText);
  const [cursor, setCursor] = useState(originalText.length);
  const {
    entry: formulaError,
    open: showFormulaError,
    close: closeFormulaError,
  } = useModalState<string>();
  // Formula helper popup state: the highlighted row in list mode and the text
  // on which the user dismissed it with Escape. Editing the text shows it
  // again. The popup itself is rendered via a portal, to escape
  // `overflow: hidden`.
  const [helperSelected, setHelperSelected] = useState(0);
  const [helperDismissedText, setHelperDismissedText] = useState<string | null>(
    null,
  );

  const formulaRef = useRef<HTMLDivElement>(null);
  const maskRef = useRef<HTMLDivElement>(null);
  const textareaRef = useRef<HTMLTextAreaElement>(null);

  useEffect(() => {
    setText(originalText);
    const textarea = textareaRef.current;
    // Only rewrite the textarea (and snap the caret to the end) when the value
    // changed from the OUTSIDE — a different cell selected, or a new edit
    // session. While the user types, `originalText` is derived from the same
    // text being edited and flows back in unchanged, so the DOM value already
    // matches; rewriting here would yank the caret to the end on every
    // keystroke (and break clicking in the middle).
    if (textarea && textarea.value !== originalText) {
      textarea.value = originalText;
      // If the value changed because a reference is being inserted at the cursor
      // (cruise mode: clicking/dragging cells in the grid), keep the caret right
      // after the inserted reference. Snapping to the end is only correct when
      // the reference sits at the end of the formula; in the middle it would
      // strand the caret past the rest of the text.
      const cell = workbookState.getEditingCell();
      const referencedStr = cell?.referencedRange?.str;
      if (cell && (referencedStr || cell.needsReplacementReference)) {
        const caret = cell.cursorStart + (referencedStr?.length ?? 0);
        textarea.setSelectionRange(caret, caret);
        setCursor(caret);
      } else {
        setCursor(originalText.length);
      }
    }
  }, [originalText, workbookState]);

  const { onKeyDown } = useKeyDown({
    model,
    onEditEnd,
    onTextUpdated,
    workbookState,
    textareaRef,
  });

  useEffect(() => {
    const cell = workbookState.getEditingCell();
    if (!canEdit || !cell) {
      return;
    }
    const { editorWidth, editorHeight } = cell;
    if (formulaRef.current) {
      const scrollWidth = formulaRef.current.scrollWidth;
      if (scrollWidth > editorWidth - 5) {
        cell.editorWidth = scrollWidth + 10;
      }
      const scrollHeight = formulaRef.current.scrollHeight;
      if (scrollHeight > editorHeight) {
        cell.editorHeight = scrollHeight;
      }
    }
    if (type === cell.focus && !cell.needsReplacementReference) {
      textareaRef.current?.focus({ preventScroll: true });
    }
  });

  const onChange = useCallback(() => {
    const textarea = textareaRef.current;
    const editing = workbookState.getEditingCell();
    if (!canEdit || !textarea || !editing) {
      return;
    }
    const shownReference = editing.referencedRange?.str ?? "";
    const cell = workbookState.syncEditingCell(model);
    if (!cell) {
      // The edited cell is gone: give the focus back to the workbook
      onEditEnd();
      return;
    }
    const reference = cell.referencedRange?.str ?? "";
    if (reference !== shownReference) {
      // A paste, drop or input method can change the text before a host
      // redraw shows the rebuilt reference
      const rebased = rebaseEditorInput(
        cell.text,
        cell.cursorStart,
        shownReference,
        reference,
        textarea.value,
        textarea.selectionStart,
      );
      textarea.value = rebased.text;
      textarea.setSelectionRange(rebased.caret, rebased.caret);
    }
    const value = textarea.value;
    if (value !== cell.text) {
      cell.needsReplacementReference = false;
    }
    cell.text = value;
    cell.referencedRange = null;
    cell.cursorStart = textarea.selectionStart;
    cell.cursorEnd = textarea.selectionEnd;
    const styledFormula = getFormulaHTML(model, value);
    if (value === "" && type === "cell") {
      // When we delete the content of a cell we jump to accept mode
      cell.mode = "accept";
    }
    workbookState.setEditingCell(cell);

    workbookState.setActiveRanges(styledFormula.activeRanges);
    setText(cell.text);
    setCursor(textarea.selectionStart);

    onTextUpdated();

    // Should we stop propagations?
    // event.stopPropagation();
    // event.preventDefault();
  }, [canEdit, workbookState, model, onEditEnd, onTextUpdated, type]);

  const onBlur = (event: React.FocusEvent<HTMLTextAreaElement>) => {
    // Disabling the focused textarea can blur it during the DOM commit.
    if (!canEdit || event.currentTarget.disabled) {
      return;
    }
    const cell = workbookState.getEditingCell();
    if (type !== cell?.focus) {
      // If the onBlur event is called because we switch from the cell editor to the formula editor
      // or vice versa, do nothing
      return;
    }
    // This happens if the blur hasn't been taken care before by
    // onclick or onpointerdown events
    const synced = workbookState.syncEditingCell(model);
    if (synced?.needsReplacementReference) {
      onTextUpdated();
      return;
    }
    if (textareaRef.current) {
      textareaRef.current.value = "";
    }
    if (synced) {
      model.setUserInput(
        synced.sheet,
        synced.row,
        synced.column,
        workbookState.getEditingText(),
      );
      workbookState.clearEditingCell();
    }
    onEditEnd();
  };

  const cell = workbookState.getEditingCell();

  const showEditor = (canEdit && cell !== null) || type === "formula-bar";
  const mtext = cell ? workbookState.getEditingText() : originalText;
  // In read-only mode the formula is rendered as plain grey text
  const styledFormula = canEdit
    ? getFormulaHTML(model, mtext, cursor).html
    : mtext;

  // For now formula helper is only available in English, so we hide it for other languages.
  // This is a temporary measure until we have a more robust solution for localization.
  const language = model.getLanguage();
  const locale = model.getLocale();
  const helperAvailable = language === "en" && locale === "en";

  // The formula helper is shown while editing a formula in whichever editor
  // currently has focus — the cell editor or the formula bar (both render this
  // same component). Gating on `cell.focus === type` keeps a single popup. We
  // compute the completion here so the keyboard handler and the popup share one
  // source.
  const helperActive =
    helperAvailable &&
    cell !== null &&
    cell.focus === type &&
    text.startsWith("=") &&
    helperDismissedText !== text;
  const completion = helperActive ? getCompletion(model, text, cursor) : null;

  const showHelper = helperAvailable && completion !== null;

  // Reset the highlighted row whenever the formula or caret changes (typing,
  // clicking); arrow-key navigation is preventDefaulted so it does not land
  // here.
  // biome-ignore lint/correctness/useExhaustiveDependencies: reset on edit/caret
  useEffect(() => {
    setHelperSelected(0);
  }, [text, cursor]);

  // Anchor the popup to the textarea, flipping above / right-aligning it when
  // it would overflow the viewport.
  const { menuRef: helperRef, position: helperPosition } = useMenuPosition(
    showHelper,
    textareaRef,
  );

  // Replace the partial name with `NAME(` for a function, or `NAME` for a
  // defined name, and place the caret right after it.
  // Takes an explicit index so a row click can accept the row it lands on directly.
  const acceptHelperFunction = (index: number = helperSelected) => {
    const textarea = textareaRef.current;
    if (!textarea || completion?.kind !== "list") {
      return;
    }
    const result = applyListCompletion(
      textarea.value,
      textarea.selectionStart,
      completion,
      index,
    );
    textarea.value = result.text;
    textarea.setSelectionRange(result.cursor, result.cursor);
    onChange();
  };

  // Let the helper consume navigation keys before the editor's own handler.
  // Returns true when the event was handled.
  const handleHelperKeyDown = (
    event: ReactKeyboardEvent<HTMLTextAreaElement>,
  ): boolean => {
    if (!completion) {
      return false;
    }
    if (event.key === "Escape") {
      // The text this key acts on, even if a sync just rewrote it
      setHelperDismissedText(event.currentTarget.value);
      event.preventDefault();
      event.stopPropagation();
      return true;
    }
    if (completion.kind !== "list") {
      return false;
    }
    if (event.key === "ArrowDown") {
      setHelperSelected((value) =>
        Math.min(value + 1, completion.matches.length - 1),
      );
    } else if (event.key === "ArrowUp") {
      setHelperSelected((value) => Math.max(value - 1, 0));
    } else if (event.key === "Enter" || event.key === "Tab") {
      // A defined name that is already fully typed has nothing to complete:
      // leave the key to the editor, so Enter commits the cell as usual.
      const textarea = textareaRef.current;
      if (
        textarea &&
        applyListCompletion(
          textarea.value,
          textarea.selectionStart,
          completion,
          helperSelected,
        ).text === textarea.value
      ) {
        return false;
      }
      acceptHelperFunction();
    } else {
      return false;
    }
    event.preventDefault();
    event.stopPropagation();
    return true;
  };

  return (
    <>
      <Alert
        dialogKey={formulaError?.id}
        open={formulaError !== null}
        onClose={() => closeFormulaError(formulaError?.id)}
        title={t("error_dialog.error_editing_formula")}
        message={formulaError?.value}
      />
      <div
        className={`ic-editor-container${showEditor ? "" : " ic-editor-container--hidden"}${canEdit ? "" : " ic-editor-container--readonly"}`}
      >
        <div
          ref={maskRef}
          style={{
            ...commonCSS,
            textAlign: "left",
            pointerEvents: "none",
            height: "100%",
          }}
        >
          <div
            style={{
              display: "inline-block",
            }}
            ref={formulaRef}
          >
            {styledFormula}
          </div>
        </div>
        <textarea
          ref={textareaRef}
          rows={1}
          style={{
            ...commonCSS,
            color: "transparent",
            backgroundColor: "transparent",
            caretColor,
            outline: "none",
            resize: "none",
            border: "none",
            height: "100%",
            overflow: "hidden",
            alignContent: "baseline",
          }}
          defaultValue={text}
          spellCheck="false"
          onKeyDown={(event) => {
            const editing = workbookState.getEditingCell();
            if (!canEdit || !editing) {
              return;
            }
            try {
              const previousReference = editing.referencedRange?.str;
              const synced = workbookState.syncEditingCell(model);
              if (!synced) {
                event.stopPropagation();
                event.preventDefault();
                onEditEnd();
                return;
              }
              const reference = synced.referencedRange?.str;
              const referenceChanged = reference !== previousReference;
              if (referenceChanged) {
                // Use the resolved reference even if the host has not redrawn
                // yet. Browser input methods use the textarea's current value.
                const textarea = event.currentTarget;
                const value = workbookState.getEditingText();
                const caret = synced.cursorStart + (reference?.length ?? 0);
                textarea.value = value;
                textarea.setSelectionRange(caret, caret);
                setText(value);
                setCursor(caret);
                onTextUpdated();
              }
              // The helper's completion is computed from the text before a
              // rebuilt reference. It can still be closed: Escape must not
              // cancel the draft while it is open.
              if (
                (!referenceChanged || event.key === "Escape") &&
                handleHelperKeyDown(event)
              ) {
                return;
              }
              onKeyDown(event, synced);
            } catch (error) {
              // quit editing without modifying the cell
              workbookState.cancelEditingCell(model);
              onEditEnd();
              showFormulaError(errorMessage(error));
            }
          }}
          disabled={!canEdit}
          onChange={onChange}
          onBlur={onBlur}
          onPointerDown={(event) => {
            if (!canEdit) {
              return;
            }
            // We are either clicking in the same cell we are editing,
            // in which case we just change the mode to edit, or we click
            // in a different editor, in which case we switch the focus
            const cell = workbookState.syncEditingCell(model);
            if (cell) {
              // We make sure the mode is edit
              cell.mode = "edit";
              cell.focus = type;
              workbookState.setEditingCell(cell);
              event.stopPropagation();
            }
          }}
          onScroll={() => {
            if (maskRef.current && textareaRef.current) {
              maskRef.current.style.left = `-${textareaRef.current.scrollLeft}px`;
              maskRef.current.style.top = `-${textareaRef.current.scrollTop}px`;
            }
          }}
          onSelect={(event) => {
            // Track caret moves (arrows, clicks) so the helper follows along.
            setCursor(event.currentTarget.selectionStart);
          }}
          onPaste={(event) => event.stopPropagation()}
          onCopy={(event) => event.stopPropagation()}
          onDoubleClick={(event) => event.stopPropagation()}
          onCut={(event) => event.stopPropagation()}
        />
      </div>
      {showHelper
        ? createAnchoredPortal(
            <div
              ref={helperRef}
              style={{
                position: "fixed",
                ...helperPosition,
              }}
            >
              <FormulaHelper
                completion={completion}
                selected={helperSelected}
                onSelect={setHelperSelected}
                onAccept={acceptHelperFunction}
              />
            </div>,
            textareaRef.current,
          )
        : null}
    </>
  );
};
export default Editor;
