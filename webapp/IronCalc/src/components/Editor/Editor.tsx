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
  type ChangeEvent,
  type CSSProperties,
  type KeyboardEvent as ReactKeyboardEvent,
  useCallback,
  useEffect,
  useLayoutEffect,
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
import type { EditingCell, WorkbookState } from "../workbookState";
import {
  type DraftInput,
  displayDraft,
  draftSelection,
  type EditorSelection,
  keyActsOnRedraw,
  missingTokenAt,
  navigationKeys,
  rebaseEditorInput,
  redrawnDeletionCaret,
  sameSelection,
  selectsAll,
  type TextSelection,
} from "./rebaseInput";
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

type RenderedDraft = { cell: EditingCell; input: DraftInput };

interface BeforeEditorInput {
  selection: TextSelection;
  deletion?: {
    cell: EditingCell;
    value: string;
    inputType: string;
  };
}

function readSelection(textarea: HTMLTextAreaElement): EditorSelection {
  return {
    start: textarea.selectionStart,
    end: textarea.selectionEnd,
    direction: textarea.selectionDirection,
  };
}

const noneDirectionCoercion = new WeakMap<Document, boolean>();

function coercesNoneToForward(document: Document): boolean {
  const cached = noneDirectionCoercion.get(document);
  if (cached !== undefined) {
    return cached;
  }
  const probe = document.createElement("textarea");
  probe.value = "a";
  probe.setSelectionRange(0, 1, "none");
  const coerces = probe.selectionDirection === "forward";
  noneDirectionCoercion.set(document, coerces);
  return coerces;
}

function writeDraft(
  textarea: HTMLTextAreaElement,
  draft: RenderedDraft,
  previous: RenderedDraft | null,
  {
    selectNewlyMissing = true,
    deferAmbiguous = false,
    caret,
    afterNativeKey = false,
  }: {
    selectNewlyMissing?: boolean;
    deferAmbiguous?: boolean;
    // Where a pending deletion must find its character in the redraw
    caret?: number;
    // A deferred key left the selection in the shown text without input
    afterNativeKey?: boolean;
  } = {},
) {
  const value = displayDraft(draft.input);
  const old = previous?.cell === draft.cell ? previous.input : null;
  const selection =
    caret === undefined
      ? draftSelection(
          draft.input,
          old,
          {
            value: textarea.value,
            selection: readSelection(textarea),
            focused: textarea.ownerDocument.activeElement === textarea,
          },
          { start: draft.cell.cursorStart, end: draft.cell.cursorEnd },
          selectNewlyMissing,
          afterNativeKey,
        )
      : { start: caret, end: caret, direction: "none" as const };
  if (selection?.retry && deferAmbiguous) {
    return selection;
  }
  // Set the live value on a new draft even when React's defaultValue already
  // matches. An untouched textarea can otherwise reset its caret on focus.
  if (!old || textarea.value !== value) {
    textarea.value = value;
  }
  if (!selection) {
    return null;
  }
  const actual = readSelection(textarea);
  const coerces =
    selection.direction === "none" &&
    actual.direction === "forward" &&
    coercesNoneToForward(textarea.ownerDocument);
  if (!sameSelection(selection, actual, coerces)) {
    textarea.setSelectionRange(
      selection.start,
      selection.end,
      selection.direction,
    );
  }
  return selection;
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
  const [cursor, setCursor] = useState(originalText.length);
  const {
    entry: formulaError,
    open: showFormulaError,
    close: closeFormulaError,
  } = useModalState<string>();
  const [helperSelected, setHelperSelected] = useState(0);
  const [helperDismissal, setHelperDismissal] = useState<{
    cell: EditingCell;
    revision: number;
  } | null>(null);

  const formulaRef = useRef<HTMLDivElement>(null);
  const maskRef = useRef<HTMLDivElement>(null);
  const textareaRef = useRef<HTMLTextAreaElement>(null);
  const rendered = useRef<RenderedDraft | null>(null);
  const beforeInput = useRef<BeforeEditorInput | undefined>(undefined);
  const composing = useRef<EditingCell | null>(null);
  const deferredNativeInput = useRef<EditingCell | null>(null);

  const cell = workbookState.getEditingCell();
  const input = workbookState.getEditingInput();
  const mtext = cell ? displayDraft(input) : originalText;

  useLayoutEffect(() => {
    const textarea = textareaRef.current;
    if (composing.current && composing.current !== cell) {
      composing.current = null;
      beforeInput.current = undefined;
    }
    if (deferredNativeInput.current !== cell) {
      deferredNativeInput.current = null;
    }
    if (helperDismissal && helperDismissal.cell !== cell) {
      setHelperDismissal(null);
    }
    if (
      !textarea ||
      (cell &&
        (composing.current === cell || deferredNativeInput.current === cell))
    ) {
      return;
    }
    if (cell) {
      const draft = { cell, input };
      const previous = rendered.current;
      writeDraft(textarea, draft, previous);
      rendered.current = draft;
      if (
        canEdit &&
        type === cell.focus &&
        cell.missingReferenceAt === null &&
        textarea.ownerDocument.activeElement !== textarea
      ) {
        textarea.focus({ preventScroll: true });
        if (previous?.cell !== cell && !input.reference) {
          textarea.setSelectionRange(cell.cursorStart, cell.cursorEnd);
        }
      }
    } else {
      rendered.current = null;
      if (textarea.value !== originalText) {
        textarea.value = originalText;
      }
    }
    setCursor(textarea.selectionStart);
  });

  useLayoutEffect(() => {
    const textarea = textareaRef.current;
    if (!textarea) {
      return;
    }
    const recordSelection = ({ inputType }: InputEvent) => {
      if (!composing.current) {
        const selection = readSelection(textarea);
        const cell = workbookState.getEditingCell();
        const deletion =
          cell &&
          selection.start === selection.end &&
          (inputType === "deleteContentBackward" ||
            inputType === "deleteContentForward")
            ? { cell, value: textarea.value, inputType }
            : undefined;
        beforeInput.current = { selection, deletion };
      }
    };
    textarea.addEventListener("beforeinput", recordSelection);
    return () => textarea.removeEventListener("beforeinput", recordSelection);
  }, [workbookState]);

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
  });

  const endLostDraft = useCallback(
    (textarea: HTMLTextAreaElement) => {
      if (textarea.ownerDocument.activeElement === textarea) {
        textarea
          .closest<HTMLElement>(".ic-workbook-container")
          ?.focus({ preventScroll: true });
      }
      onEditEnd();
    },
    [onEditEnd],
  );

  const onChange = useCallback(
    (event?: ChangeEvent<HTMLTextAreaElement>) => {
      const textarea = textareaRef.current;
      const editing = workbookState.getEditingCell();
      if (!canEdit || !textarea || !editing || composing.current === editing) {
        return;
      }
      const afterNativeKey = deferredNativeInput.current === editing;
      deferredNativeInput.current = null;
      const previousInput = beforeInput.current;
      beforeInput.current = undefined;
      const shown =
        rendered.current?.cell === editing ? rendered.current.input : null;
      const cell = workbookState.syncEditingCell(model);
      if (!cell) {
        endLostDraft(textarea);
        return;
      }
      const current = workbookState.getEditingInput();
      // The formula bar starts a draft on pointerdown without drawing it. Until
      // this editor draws the draft, its textarea still shows the draft's text.
      const base = shown ?? current;
      const shownValue = displayDraft(base);
      if (textarea.value === shownValue) {
        // This includes an input event delivered again after compositionend,
        // and a deferred key that only moved the selection.
        writeDraft(textarea, { cell, input: current }, rendered.current, {
          afterNativeKey,
        });
        rendered.current = { cell, input: current };
        setCursor(textarea.selectionStart);
        onTextUpdated();
        return;
      }
      // Read before the value is written back, which resets the direction
      const selection = readSelection(textarea);
      const deletion = previousInput?.deletion;
      const nativeEvent = event?.nativeEvent;
      const deletionInputType =
        deletion?.cell === cell &&
        deletion.value === shownValue &&
        nativeEvent?.type === "input" &&
        "inputType" in nativeEvent &&
        nativeEvent.inputType === deletion.inputType
          ? deletion.inputType
          : undefined;
      const rebased = rebaseEditorInput(
        base,
        current,
        textarea.value,
        selection,
        previousInput?.selection,
        deletionInputType,
      );
      const value = displayDraft(rebased.input);
      if (!rebased.restoreLiveReference) {
        workbookState.updateEditingText(
          cell,
          rebased.input.text,
          rebased.selection.start,
          rebased.selection.end,
          rebased.input.reference?.at ?? null,
        );
      }
      if (textarea.value !== value) {
        textarea.value = value;
      }
      const { start, end } = rebased.selection;
      textarea.setSelectionRange(
        start,
        end,
        start === end ? "none" : selection.direction,
      );
      rendered.current = { cell, input: rebased.input };
      const styledFormula = getFormulaHTML(model, value);
      if (value === "" && type === "cell") {
        // When we delete the content of a cell we jump to accept mode
        cell.mode = "accept";
      }
      workbookState.setActiveRanges(styledFormula.activeRanges);
      setCursor(textarea.selectionStart);
      onTextUpdated();
    },
    [canEdit, workbookState, model, endLostDraft, onTextUpdated, type],
  );

  const applyUserInput = useCallback(
    (
      value: string,
      selection: TextSelection,
      direction?: EditorSelection["direction"],
    ) => {
      const textarea = textareaRef.current;
      if (!textarea) {
        return;
      }
      beforeInput.current = { selection: readSelection(textarea) };
      textarea.value = value;
      const { start, end } = selection;
      // onChange keeps the direction it reads back, e.g. of a backward
      // selection whose reference F4 cycled
      textarea.setSelectionRange(
        start,
        end,
        start === end ? "none" : direction,
      );
      onChange();
    },
    [onChange],
  );

  const { onKeyDown } = useKeyDown({
    model,
    onEditEnd,
    onTextUpdated,
    workbookState,
    textareaRef,
    onUserInput: applyUserInput,
  });

  const onBlur = (event: React.FocusEvent<HTMLTextAreaElement>) => {
    deferredNativeInput.current = null;
    // A composition keeps the selection it started on until it ends
    if (!composing.current) {
      beforeInput.current = undefined;
    }
    // Disabling the focused textarea can blur it during the DOM commit.
    if (
      !canEdit ||
      event.currentTarget.disabled ||
      workbookState.getGridClipboardCommand() !== null
    ) {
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
    if (synced && synced.missingReferenceAt !== null) {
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

  const showEditor = (canEdit && cell !== null) || type === "formula-bar";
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
    mtext.startsWith("=") &&
    !(
      helperDismissal?.cell === cell &&
      helperDismissal.revision === cell.inputRevision
    );
  // On a missing reference the helper completes the text in front of its
  // placeholder, so a completion is also applied there.
  const missingAt = missingTokenAt(input, cursor);
  const completion = helperActive
    ? getCompletion(
        model,
        missingAt === null ? mtext : input.text,
        missingAt ?? cursor,
      )
    : null;
  const completionCursor = (textarea: HTMLTextAreaElement) =>
    missingAt ?? textarea.selectionStart;

  const showHelper = helperAvailable && completion !== null;

  // Reset the highlighted row whenever the formula or caret changes (typing,
  // clicking); arrow-key navigation is preventDefaulted so it does not land
  // here.
  // biome-ignore lint/correctness/useExhaustiveDependencies: reset on edit/caret
  useEffect(() => {
    setHelperSelected(0);
  }, [mtext, cursor]);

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
      completionCursor(textarea),
      completion,
      index,
    );
    textarea.value = result.text;
    textarea.setSelectionRange(result.cursor, result.cursor);
    beforeInput.current = undefined;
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
      const activeDraft = workbookState.getEditingCell();
      if (activeDraft) {
        setHelperDismissal({
          cell: activeDraft,
          revision: activeDraft.inputRevision,
        });
      }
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
          completionCursor(textarea),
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
          defaultValue={originalText}
          spellCheck="false"
          onKeyDown={(event) => {
            const editing = workbookState.getEditingCell();
            if (
              !canEdit ||
              !editing ||
              composing.current === editing ||
              event.nativeEvent.isComposing
            ) {
              return;
            }
            try {
              const synced = workbookState.syncEditingCell(model);
              if (!synced) {
                event.stopPropagation();
                event.preventDefault();
                endLostDraft(event.currentTarget);
                return;
              }
              const input = workbookState.getEditingInput();
              deferredNativeInput.current = null;
              const draft = { cell: synced, input };
              const textarea = event.currentTarget;
              const referenceChanged = textarea.value !== displayDraft(input);
              const { key, altKey, ctrlKey, metaKey } = event;
              const selectAll = selectsAll(event);
              const previous = rendered.current;
              const shown = previous?.cell === synced ? previous.input : null;
              const oldReference = shown?.reference;
              const reference = input.reference;
              // The live reference changed since this editor drew it: it was
              // rewritten in place, or a first pick added it to the same text
              const redrawn =
                shown !== null &&
                reference !== null &&
                !reference.missing &&
                (oldReference
                  ? oldReference.at === reference.at &&
                    oldReference.text !== reference.text
                  : shown.text === input.text);
              let deletionCaret: number | null = null;
              if (redrawn) {
                if (
                  (key === "Backspace" || key === "Delete") &&
                  textarea.selectionStart === textarea.selectionEnd &&
                  !altKey &&
                  !ctrlKey &&
                  !metaKey
                ) {
                  deletionCaret = redrawnDeletionCaret(
                    input,
                    shown,
                    textarea.selectionStart,
                    key === "Delete",
                  );
                }
                if (
                  deletionCaret === null &&
                  !selectAll &&
                  !keyActsOnRedraw(event)
                ) {
                  // Only the browser knows what other keys delete, e.g. a
                  // word, Ctrl+H on macOS or an Android keyboard's key, and
                  // a character in a rewritten part of the reference has no
                  // place in the redraw. Let the key act on the text the
                  // user saw, then rebase its input.
                  deferredNativeInput.current = synced;
                  return;
                }
              }
              // The key acts on the text the user saw. A placeholder selected
              // now would be replaced by the key's own input, so only the keys
              // the deleted reference blocks select it. Not modifiers: Shift
              // goes down before a shifted character such as ")".
              const blocked = (key === "Enter" && !altKey) || key === "Tab";
              const editsInHandler =
                key === "F4" || (key === "Enter" && altKey);
              const deferAmbiguous =
                !blocked &&
                !editsInHandler &&
                !selectAll &&
                !navigationKeys.has(key);
              const selection = writeDraft(textarea, draft, previous, {
                selectNewlyMissing: blocked,
                deferAmbiguous,
                caret: deletionCaret ?? undefined,
              });
              if (selection?.retry && deferAmbiguous) {
                // Let input report the actual edit against the old text.
                // A modifier may be the first key in that same edit.
                deferredNativeInput.current = synced;
                return;
              }
              rendered.current = draft;
              if (referenceChanged) {
                setCursor(textarea.selectionStart);
                onTextUpdated();
              }
              if (selection?.retry && editsInHandler) {
                event.preventDefault();
                event.stopPropagation();
                return;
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
          onKeyUp={() => {
            if (deferredNativeInput.current && !composing.current) {
              // Some keys never produce input. Redraw once that key is up.
              onChange();
            }
          }}
          disabled={!canEdit}
          onChange={onChange}
          onCompositionStart={(event) => {
            composing.current = workbookState.getEditingCell();
            beforeInput.current = {
              selection: readSelection(event.currentTarget),
            };
          }}
          onCompositionEnd={() => {
            const draft = composing.current;
            composing.current = null;
            if (draft && workbookState.getEditingCell() === draft) {
              onChange();
            }
          }}
          onBlur={onBlur}
          onPointerDown={(event) => {
            if (!canEdit) {
              return;
            }
            deferredNativeInput.current = null;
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
            const textarea = event.currentTarget;
            const editing = workbookState.getEditingCell();
            if (
              editing?.focus === type &&
              textarea.value !== workbookState.getEditingText()
            ) {
              // Updating the cursor would redraw the stale textarea while a
              // pending key or composition still needs to report its input.
              return;
            }
            setCursor(textarea.selectionStart);
            // A pick reads the draft's cursor: keep it where the caret is
            if (
              canEdit &&
              editing &&
              editing.focus === type &&
              composing.current !== editing
            ) {
              workbookState.setEditingSelection(
                editing,
                textarea.selectionStart,
                textarea.selectionEnd,
              );
            }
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
