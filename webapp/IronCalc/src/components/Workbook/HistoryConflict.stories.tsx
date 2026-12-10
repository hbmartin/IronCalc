import type { Meta, StoryObj } from "@storybook/react";
import { createRef, type RefObject, useRef, useState } from "react";
import {
  expect,
  fireEvent,
  fn,
  userEvent,
  waitFor,
  within,
} from "storybook/test";
import { IronCalc, init, Model } from "../../index";
import {
  workbookClipboardMimeType,
  writeWorkbookClipboard,
} from "../clipboard";
import { Confirm } from "../Modal";
import {
  headerColumnWidth,
  headerRowHeight,
} from "../WorksheetCanvas/constants";
import { WorkbookState } from "../workbookState";
import Workbook from "./Workbook";
import type { WorkbookActions } from "./workbookActions";

type Direction = "undo" | "redo";
type Scenario = "autofill" | "paste-undo" | "paste-redo" | "merge-resync";

function blockedAutofill(direction: Direction): Model {
  const model = new Model("History conflict", "en", "UTC", "en");
  const source = { sheet: 0, row: 1, column: 1, width: 2, height: 1 };
  model.setUserInput(0, 1, 1, "Source");
  model.mergeCells(source);
  if (direction === "undo") {
    model.setUserArrayFormula(0, 2, 1, 2, 1, "={1,2}");
  }
  model.autoFillRows(source, 2);
  if (direction === "redo") {
    model.setUserInput(0, 10, 1, "Later redo");
    model.undo();
    model.undo();
  }
  model.flushSendQueue();
  const peer = Model.fromBytes(model.toBytes(), "en");
  if (direction === "undo") {
    peer.setUserInput(0, 2, 1, "Peer edit");
  } else {
    peer.setUserArrayFormula(0, 2, 1, 2, 1, "={1,2}");
  }
  model.applyExternalDiffs(peer.flushSendQueue());
  return model;
}

function editAsPeer(model: Model, edit: (peer: Model) => void) {
  model.flushSendQueue();
  const peer = Model.fromBytes(model.toBytes(), "en");
  edit(peer);
  model.applyExternalDiffs(peer.flushSendQueue());
}

function pasteMergedCells(model: Model, row: number) {
  model.setSelectedCell(1, 2);
  model.setSelectedRange(1, 2, 1, 3);
  const clipboard = model.copyToClipboard();
  model.setSelectedCell(row, 2);
  model.pasteFromClipboard(0, clipboard.range, clipboard.data, false);
}

function addBlockedPasteUndo(model: Model, row: number) {
  model.setUserArrayFormula(0, row, 2, 2, 1, "={1,2}");
  pasteMergedCells(model, row);
  editAsPeer(model, (peer) => peer.setUserInput(0, row, 2, "Peer edit"));
}

function createHistoryModel(scenario: Scenario, direction: Direction): Model {
  if (scenario === "autofill") {
    return blockedAutofill(direction);
  }
  const model = new Model("History conflict", "en", "UTC", "en");
  const merge = { sheet: 0, row: 2, column: 2, width: 2, height: 1 };
  if (scenario === "merge-resync") {
    model.setUserArrayFormula(0, 5, 1, 3, 1, "={1,2,3}");
    model.mergeCells(merge);
    model.undo();
    editAsPeer(model, (peer) => {
      peer.setSelectedCell(5, 1);
      peer.setSelectedRange(5, 1, 5, 3);
      const clipboard = peer.copyToClipboard();
      peer.setSelectedCell(2, 1);
      peer.pasteFromClipboard(0, clipboard.range, clipboard.data, true);
    });
    return model;
  }
  model.setUserInput(0, 1, 2, "Source");
  model.mergeCells({ ...merge, row: 1 });
  if (scenario === "paste-undo") {
    addBlockedPasteUndo(model, 2);
  } else {
    pasteMergedCells(model, 2);
    model.setUserInput(0, 10, 1, "Later redo");
    model.undo();
    model.undo();
    editAsPeer(model, (peer) => {
      peer.setUserArrayFormula(0, 2, 2, 2, 1, "={1,2}");
    });
  }
  return model;
}

const REPLAY_FAILURE = "Replay failed in the host";

function HistoryConflictHarness({
  direction,
  scenario = "autofill",
  secondReplay = "model",
  legacyModel = false,
  failingReplay = false,
  hostControls = false,
}: {
  direction: Direction;
  scenario?: Scenario;
  secondReplay?: "model" | "workbook";
  legacyModel?: boolean;
  failingReplay?: boolean;
  hostControls?: boolean;
}) {
  const replayFails = useRef(failingReplay);
  const [original] = useState(() => {
    const model = createHistoryModel(scenario, direction);
    if (legacyModel) {
      // Wasm builds before `skipBlockedHistory` cannot skip one exact entry.
      Object.defineProperty(model, "skipBlockedHistory", { value: undefined });
    }
    if (failingReplay) {
      // The replay fails with an ordinary error until the host fixes it.
      const replay = model[direction].bind(model);
      Object.defineProperty(model, direction, {
        value: () => {
          if (replayFails.current) {
            throw new Error(REPLAY_FAILURE);
          }
          replay();
        },
      });
    }
    return model;
  });
  const [replacement] = useState(
    () => new Model("Replacement", "en", "UTC", "en"),
  );
  const [workbookState] = useState(() => new WorkbookState());
  const [useReplacement, setUseReplacement] = useState(false);
  const [canEdit, setCanEdit] = useState(true);
  const [mounted, setMounted] = useState(true);
  const [hostConfirmOpen, setHostConfirmOpen] = useState(false);
  const [cellReadback, setCellReadback] = useState("");
  const actions = useRef<WorkbookActions>(null);
  const model = useReplacement ? replacement : original;
  return (
    <>
      <button
        type="button"
        onClick={() => {
          try {
            actions.current?.[direction]();
          } catch (error) {
            // The workbook shows this failure in its own alert.
            if (!(error instanceof Error && error.message === REPLAY_FAILURE)) {
              throw error;
            }
          }
        }}
      >
        Replay from host
      </button>
      {failingReplay && (
        <button
          type="button"
          onClick={() => {
            replayFails.current = !replayFails.current;
          }}
        >
          Toggle replay failure
        </button>
      )}
      <button
        type="button"
        onClick={() => {
          // A failed insert opens an ordinary alert, one not about history.
          Object.defineProperty(model, "insertColumns", {
            configurable: true,
            value: () => {
              throw new Error("Insert refused by the host");
            },
          });
          try {
            actions.current?.insertColumnsLeft();
          } finally {
            Reflect.deleteProperty(model, "insertColumns");
          }
        }}
      >
        Show an insert error from host
      </button>
      <button
        type="button"
        onClick={() => actions.current?.openCustomNumberFormat()}
      >
        Open number format from host
      </button>
      {hostControls && (
        <>
          <button type="button" onClick={() => actions.current?.redo()}>
            Redo from host
          </button>
          <button
            type="button"
            onClick={() => {
              actions.current?.openCustomNumberFormat();
              actions.current?.[direction]();
            }}
          >
            Open format then replay in one event
          </button>
          <button
            type="button"
            onClick={() => {
              actions.current?.[direction]();
              actions.current?.openCustomNumberFormat();
            }}
          >
            Replay then open format in one event
          </button>
          <button
            type="button"
            onClick={() => actions.current?.openLinkDialog()}
          >
            Open link from host
          </button>
          <button type="button" onClick={() => actions.current?.paste()}>
            Paste from host
          </button>
          <button type="button" onClick={() => setHostConfirmOpen(true)}>
            Open host confirm
          </button>
          <button
            type="button"
            onClick={() => {
              model.setSelectedSheet(
                model.getWorksheetsProperties().length - 1,
              );
              actions.current?.refresh();
            }}
          >
            Select last sheet from host
          </button>
          <button type="button" onClick={() => setMounted((value) => !value)}>
            Toggle workbook mount
          </button>
          <button
            type="button"
            onClick={() => {
              setCellReadback(
                JSON.stringify(
                  [original, replacement].map((workbook) => {
                    const { sheet, row, column } = workbook.getSelectedView();
                    return {
                      content: workbook.getCellContent(sheet, row, column),
                      format: workbook.getCellStyle(sheet, row, column).style
                        .num_fmt,
                      link: workbook.getCellLink(sheet, row, column) ?? null,
                    };
                  }),
                ),
              );
            }}
          >
            Read selected cells
          </button>
          <output aria-label="Selected cell values">{cellReadback}</output>
        </>
      )}
      <button type="button" onClick={() => setCanEdit((editable) => !editable)}>
        Toggle read-only
      </button>
      <button
        type="button"
        onClick={() => setUseReplacement((replaced) => !replaced)}
      >
        Switch workbook
      </button>
      <button
        type="button"
        onClick={() => {
          model.setUserInput(0, 20, 1, "Newer edit");
          model.setSelectedCell(20, 1);
          actions.current?.refresh();
        }}
      >
        Add newer edit from host
      </button>
      {scenario === "paste-undo" && (
        <button
          type="button"
          onClick={() => {
            addBlockedPasteUndo(model, 3);
            if (secondReplay === "workbook") {
              actions.current?.undo();
              return;
            }
            try {
              model.undo();
            } catch (error) {
              if (
                error instanceof Error &&
                error.name === "IronCalcMergeHistoryConflict"
              ) {
                return;
              }
              throw error;
            }
            throw new Error("Expected the second paste undo to be blocked");
          }}
        >
          Replay a newer blocked paste from host
        </button>
      )}
      {scenario === "paste-redo" && (
        <button
          type="button"
          onClick={() =>
            editAsPeer(model, (peer) => peer.rangeClearContents(0, 2, 2, 2, 3))
          }
        >
          Clear the peer blocker
        </button>
      )}
      {mounted && (
        <div className="ic-widget" style={{ height: 480 }}>
          <Workbook
            ref={actions}
            model={model}
            workbookState={workbookState}
            canEdit={canEdit}
          />
        </div>
      )}
      {/* A dialog of the host application, in the workbook's portal root. */}
      <Confirm
        open={hostConfirmOpen}
        onClose={() => setHostConfirmOpen(false)}
        onConfirm={() => {}}
        title="Host confirm"
        message="A dialog of the host application."
      />
    </>
  );
}

const meta = {
  title: "Components/Workbook/History conflict",
  component: HistoryConflictHarness,
  loaders: [
    async () => {
      await init();
      return {};
    },
  ],
} satisfies Meta<typeof HistoryConflictHarness>;

export default meta;
type Story = StoryObj<typeof meta>;

export const BlockedRedo: Story = {
  args: { direction: "redo" },
  globals: { locale: "en-US" },
  play: async ({ canvas, canvasElement }) => {
    const screen = within(canvasElement.ownerDocument.body);
    const replay = await canvas.findByRole("button", {
      name: "Replay from host",
    });
    const toggle = canvas.getByRole("button", { name: "Toggle read-only" });
    const switchWorkbook = canvas.getByRole("button", {
      name: "Switch workbook",
    });
    const getRedo = () => canvas.getByRole("button", { name: "Redo" });

    await userEvent.click(replay);
    await screen.findByRole("dialog");
    // The host can change these props while the modal is open.
    await fireEvent.click(toggle);
    await waitFor(() =>
      expect(screen.queryByRole("dialog")).not.toBeInTheDocument(),
    );
    // Closing the prompt from the host returns the focus to its opener.
    await expect(replay).toHaveFocus();
    await userEvent.click(toggle);
    await expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    await expect(getRedo()).toBeEnabled();

    await userEvent.click(replay);
    await screen.findByRole("dialog");
    await fireEvent.click(switchWorkbook);
    await waitFor(() =>
      expect(screen.queryByRole("dialog")).not.toBeInTheDocument(),
    );
    await userEvent.click(switchWorkbook);
    await expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    await expect(getRedo()).toBeEnabled();

    await userEvent.click(replay);
    const dialog = await screen.findByRole("dialog");
    await expect(dialog).toHaveTextContent(
      "this entry and every later redo entry",
    );
    await expect(dialog).toHaveTextContent("blocks this autofill");
    await expect(
      within(dialog).getByRole("button", { name: "Cancel" }),
    ).toHaveFocus();
    await userEvent.click(
      within(dialog).getByRole("button", { name: "Discard pending redos" }),
    );
    await waitFor(() => expect(getRedo()).toBeDisabled());
    await expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  },
};

export const StaleUndo: Story = {
  args: { direction: "undo" },
  globals: { locale: "es-ES" },
  play: async ({ canvas, canvasElement }) => {
    const screen = within(canvasElement.ownerDocument.body);
    await userEvent.click(
      await canvas.findByRole("button", { name: "Replay from host" }),
    );
    const dialog = await screen.findByRole("dialog", {
      name: "Un conflicto bloquea el historial",
    });
    await expect(
      within(dialog).getByRole("button", { name: "Cerrar" }),
    ).toBeInTheDocument();
    await fireEvent.click(
      canvas.getByRole("button", { name: "Add newer edit from host" }),
    );
    await userEvent.click(
      within(dialog).getByRole("button", { name: "Omitir deshacer" }),
    );
    const alert = await screen.findByRole("dialog", {
      name: "Se ha conservado el historial",
    });
    await expect(
      within(alert).getByRole("button", { name: "Cerrar" }),
    ).toBeInTheDocument();
    await userEvent.click(
      within(alert).getByRole("button", { name: "Aceptar" }),
    );
    await expect(canvas.getByDisplayValue("Newer edit")).toBeInTheDocument();
  },
};

// Skips the newer paste from its prompt, then checks that the first paste is
// still pending behind the newer array write.
async function skipNewerPaste(
  body: HTMLElement,
  replay: HTMLElement,
  prompt: HTMLElement,
) {
  const screen = within(body);
  await userEvent.click(
    within(prompt).getByRole("button", { name: "Skip undo" }),
  );
  await expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  // Undo the second array write, then confirm the first paste is still pending.
  await userEvent.click(replay);
  await userEvent.click(replay);
  await expect(await screen.findByRole("dialog")).toHaveTextContent(
    "blocks this paste",
  );
}

export const PasteUndoSupersededInModel: Story = {
  args: { direction: "undo", scenario: "paste-undo", secondReplay: "model" },
  globals: { locale: "en-US" },
  play: async ({ canvas, canvasElement }) => {
    const screen = within(canvasElement.ownerDocument.body);
    const replay = await canvas.findByRole("button", {
      name: "Replay from host",
    });
    await userEvent.click(replay);
    const first = await screen.findByRole("dialog");
    await expect(first).toHaveTextContent("blocks this paste");
    // The widget cannot see a replay made on the model, so its prompt goes
    // stale and the skip is refused.
    await fireEvent.click(
      canvas.getByRole("button", {
        name: "Replay a newer blocked paste from host",
      }),
    );
    await userEvent.click(
      within(first).getByRole("button", { name: "Skip undo" }),
    );
    const kept = await screen.findByRole("dialog", { name: "History kept" });
    await userEvent.click(within(kept).getByRole("button", { name: "OK" }));

    // The newer paste still needs its own confirmation.
    await userEvent.click(replay);
    await skipNewerPaste(
      canvasElement.ownerDocument.body,
      replay,
      await screen.findByRole("dialog"),
    );
  },
};

export const PasteUndoSupersededThroughWorkbook: Story = {
  args: { direction: "undo", scenario: "paste-undo", secondReplay: "workbook" },
  globals: { locale: "en-US" },
  play: async ({ canvas, canvasElement }) => {
    const screen = within(canvasElement.ownerDocument.body);
    const replay = await canvas.findByRole("button", {
      name: "Replay from host",
    });
    await userEvent.click(replay);
    const first = await screen.findByRole("dialog");
    await expect(first).toHaveTextContent("blocks this paste");
    // A blocked replay through the widget replaces the open prompt.
    await fireEvent.click(
      canvas.getByRole("button", {
        name: "Replay a newer blocked paste from host",
      }),
    );
    await waitFor(() => expect(first).not.toBeInTheDocument());
    const second = await screen.findByRole("dialog");
    await expect(second).toHaveTextContent("blocks this paste");
    await skipNewerPaste(canvasElement.ownerDocument.body, replay, second);
  },
};

export const RepeatedReplayReplacesPrompt: Story = {
  args: { direction: "undo", scenario: "paste-undo" },
  globals: { locale: "en-US" },
  play: async ({ canvas, canvasElement }) => {
    const screen = within(canvasElement.ownerDocument.body);
    const replay = await canvas.findByRole("button", {
      name: "Replay from host",
    });
    await userEvent.click(replay);
    const first = await screen.findByRole("dialog");
    // Retrying the same blocked entry asks again, and that prompt can skip it.
    await fireEvent.click(replay);
    await waitFor(() => expect(first).not.toBeInTheDocument());
    const second = await screen.findByRole("dialog");
    await expect(
      within(second).getByRole("button", { name: "Cancel" }),
    ).toHaveFocus();
    await userEvent.click(
      within(second).getByRole("button", { name: "Skip undo" }),
    );
    await expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  },
};

export const CancelAfterReplacementsRestoresFocus: Story = {
  args: { direction: "undo", scenario: "paste-undo" },
  globals: { locale: "en-US" },
  play: async ({ canvas, canvasElement }) => {
    const screen = within(canvasElement.ownerDocument.body);
    const replay = await canvas.findByRole("button", {
      name: "Replay from host",
    });
    replay.focus();
    await userEvent.keyboard("{Enter}");
    let dialog = await screen.findByRole("dialog");

    for (let retry = 0; retry < 2; retry += 1) {
      const previous = dialog;
      await fireEvent.click(replay);
      await waitFor(() => expect(previous).not.toBeInTheDocument());
      dialog = await screen.findByRole("dialog");
      await expect(
        within(dialog).getByRole("button", { name: "Cancel" }),
      ).toHaveFocus();
    }

    await userEvent.keyboard("{Escape}");
    await expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    await expect(replay).toHaveFocus();
  },
};

export const PasteRedoAfterPeerClearsBlocker: Story = {
  args: { direction: "redo", scenario: "paste-redo" },
  globals: { locale: "en-US" },
  play: async ({ canvas, canvasElement }) => {
    const screen = within(canvasElement.ownerDocument.body);
    const replay = await canvas.findByRole("button", {
      name: "Replay from host",
    });
    const redo = canvas.getByRole("button", { name: "Redo" });
    await userEvent.click(replay);
    const dialog = await screen.findByRole("dialog");
    await expect(dialog).toHaveTextContent("blocks this paste");
    await expect(dialog).toHaveTextContent("every later redo entry");
    await fireEvent.click(
      canvas.getByRole("button", { name: "Clear the peer blocker" }),
    );
    await userEvent.click(
      within(dialog).getByRole("button", { name: "Discard pending redos" }),
    );
    const kept = await screen.findByRole("dialog", { name: "History kept" });
    await userEvent.click(within(kept).getByRole("button", { name: "OK" }));
    await expect(redo).toBeEnabled();
    await userEvent.click(replay);
    await expect(redo).toBeEnabled();
    await userEvent.click(replay);
    await expect(redo).toBeDisabled();
  },
};

export const ReplayClosingPromptRestoresFocus: Story = {
  args: { direction: "redo", scenario: "paste-redo" },
  globals: { locale: "en-US" },
  play: async ({ canvas, canvasElement }) => {
    const screen = within(canvasElement.ownerDocument.body);
    const replay = await canvas.findByRole("button", {
      name: "Replay from host",
    });
    replay.focus();
    await userEvent.keyboard("{Enter}");
    const dialog = await screen.findByRole("dialog");
    await expect(
      within(dialog).getByRole("button", { name: "Cancel" }),
    ).toHaveFocus();
    // Once the peer clears the blocker, a retry from the host succeeds and
    // closes the prompt without going through its buttons.
    await fireEvent.click(
      canvas.getByRole("button", { name: "Clear the peer blocker" }),
    );
    await fireEvent.click(replay);
    await waitFor(() => expect(dialog).not.toBeInTheDocument());
    await expect(replay).toHaveFocus();
  },
};

export const MergeNeedsRecoveryData: Story = {
  args: { direction: "redo", scenario: "merge-resync" },
  globals: { locale: "en-US" },
  play: async ({ canvas, canvasElement }) => {
    const screen = within(canvasElement.ownerDocument.body);
    await userEvent.click(
      await canvas.findByRole("button", { name: "Replay from host" }),
    );
    const dialog = await screen.findByRole("dialog");
    await expect(dialog).toHaveTextContent(
      "Resync if you need to recover them",
    );
    await expect(dialog).toHaveTextContent(
      "If you can discard the array, clear it and retry.",
    );
    // Its message is the dialog's description, read with its name.
    await expect(dialog).toHaveAccessibleDescription(
      /Resync if you need to recover them/,
    );
  },
};

export const LegacyModelShowsConflictAlert: Story = {
  args: {
    direction: "undo",
    scenario: "paste-undo",
    legacyModel: true,
    hostControls: true,
  },
  globals: { locale: "en-US" },
  play: async ({ canvas, canvasElement }) => {
    const screen = within(canvasElement.ownerDocument.body);
    await userEvent.click(
      await canvas.findByRole("button", { name: "Replay from host" }),
    );
    // A build without `skipBlockedHistory` explains the conflict but cannot
    // offer to skip the entry.
    const alert = await screen.findByRole("dialog", {
      name: "A conflict blocks history replay",
    });
    await expect(alert).toHaveTextContent("blocks this paste");
    await expect(
      within(alert).queryByRole("button", { name: "Skip undo" }),
    ).not.toBeInTheDocument();
    await fireEvent.click(
      canvas.getByRole("button", { name: "Redo from host" }),
    );
    await expect(alert).toBeInTheDocument();
    await userEvent.click(within(alert).getByRole("button", { name: "OK" }));
    await expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    await expect(canvas.getByRole("button", { name: "Undo" })).toBeEnabled();
  },
};

export const LegacyAlertClosesAfterSuccessfulReplay: Story = {
  args: { direction: "redo", scenario: "paste-redo", legacyModel: true },
  globals: { locale: "en-US" },
  play: async ({ canvas, canvasElement }) => {
    const screen = within(canvasElement.ownerDocument.body);
    const replay = await canvas.findByRole("button", {
      name: "Replay from host",
    });
    const redo = canvas.getByRole("button", { name: "Redo" });

    replay.focus();
    await userEvent.keyboard("{Enter}");
    const alert = await screen.findByRole("dialog", {
      name: "A conflict blocks history replay",
    });
    await expect(
      within(alert).getByRole("button", { name: "OK" }),
    ).toHaveFocus();
    await expect(
      within(alert).queryByRole("button", { name: "Discard pending redos" }),
    ).not.toBeInTheDocument();

    await fireEvent.click(
      canvas.getByRole("button", { name: "Clear the peer blocker" }),
    );
    await fireEvent.click(replay);
    await waitFor(() => expect(alert).not.toBeInTheDocument());
    await expect(replay).toHaveFocus();
    await expect(redo).toBeEnabled();

    await userEvent.keyboard("{Enter}");
    await expect(redo).toBeDisabled();
    await expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  },
};

export const LegacyAlertClosesWhenWorkbookContextChanges: Story = {
  args: { direction: "redo", legacyModel: true },
  globals: { locale: "en-US" },
  play: async ({ canvas, canvasElement }) => {
    const screen = within(canvasElement.ownerDocument.body);
    const replay = await canvas.findByRole("button", {
      name: "Replay from host",
    });
    const readOnly = canvas.getByRole("button", { name: "Toggle read-only" });
    const switchWorkbook = canvas.getByRole("button", {
      name: "Switch workbook",
    });

    for (const change of [readOnly, switchWorkbook]) {
      replay.focus();
      await userEvent.keyboard("{Enter}");
      const alert = await screen.findByRole("dialog", {
        name: "A conflict blocks history replay",
      });
      await expect(
        within(alert).getByRole("button", { name: "OK" }),
      ).toHaveFocus();
      await fireEvent.click(change);
      await waitFor(() => expect(alert).not.toBeInTheDocument());
      await expect(replay).toHaveFocus();

      await fireEvent.click(change);
      await expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
      await expect(canvas.getByRole("button", { name: "Redo" })).toBeEnabled();
    }

    await userEvent.keyboard("{Enter}");
    await expect(
      await screen.findByRole("dialog", {
        name: "A conflict blocks history replay",
      }),
    ).toBeInTheDocument();
  },
};

export const ReplayErrorClosesAfterSuccessfulReplay: Story = {
  args: { direction: "redo", scenario: "paste-redo", failingReplay: true },
  globals: { locale: "en-US" },
  play: async ({ canvas, canvasElement }) => {
    const screen = within(canvasElement.ownerDocument.body);
    const replay = await canvas.findByRole("button", {
      name: "Replay from host",
    });
    const redo = canvas.getByRole("button", { name: "Redo" });
    await userEvent.click(
      canvas.getByRole("button", { name: "Clear the peer blocker" }),
    );

    replay.focus();
    await userEvent.keyboard("{Enter}");
    const alert = await screen.findByRole("dialog", { name: "Redo" });
    await expect(alert).toHaveTextContent(REPLAY_FAILURE);
    await expect(
      within(alert).getByRole("button", { name: "OK" }),
    ).toHaveFocus();

    // Once the host fixes the failure, a retry succeeds and closes the alert.
    await fireEvent.click(
      canvas.getByRole("button", { name: "Toggle replay failure" }),
    );
    await fireEvent.click(replay);
    await waitFor(() => expect(alert).not.toBeInTheDocument());
    await expect(replay).toHaveFocus();
    await expect(redo).toBeEnabled();
  },
};

export const ReplayErrorClosesWhenWorkbookContextChanges: Story = {
  args: { direction: "redo", failingReplay: true },
  globals: { locale: "en-US" },
  play: async ({ canvas, canvasElement }) => {
    const screen = within(canvasElement.ownerDocument.body);
    const replay = await canvas.findByRole("button", {
      name: "Replay from host",
    });
    const readOnly = canvas.getByRole("button", { name: "Toggle read-only" });
    const switchWorkbook = canvas.getByRole("button", {
      name: "Switch workbook",
    });

    for (const change of [readOnly, switchWorkbook]) {
      replay.focus();
      await userEvent.keyboard("{Enter}");
      const alert = await screen.findByRole("dialog", { name: "Redo" });
      await expect(
        within(alert).getByRole("button", { name: "OK" }),
      ).toHaveFocus();
      await fireEvent.click(change);
      await waitFor(() => expect(alert).not.toBeInTheDocument());
      await expect(replay).toHaveFocus();

      await fireEvent.click(change);
      await expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    }
  },
};

export const HistoryKeptClosesAfterSuccessfulReplay: Story = {
  args: { direction: "redo", scenario: "paste-redo" },
  globals: { locale: "en-US" },
  play: async ({ canvas, canvasElement }) => {
    const screen = within(canvasElement.ownerDocument.body);
    const replay = await canvas.findByRole("button", {
      name: "Replay from host",
    });
    const redo = canvas.getByRole("button", { name: "Redo" });

    replay.focus();
    await userEvent.keyboard("{Enter}");
    const prompt = await screen.findByRole("dialog", {
      name: "A conflict blocks history replay",
    });
    await fireEvent.click(
      canvas.getByRole("button", { name: "Clear the peer blocker" }),
    );
    await userEvent.click(
      within(prompt).getByRole("button", { name: "Discard pending redos" }),
    );
    const kept = await screen.findByRole("dialog", { name: "History kept" });

    // The blocker is gone, so a retry from the host succeeds and closes the
    // alert about the refused skip.
    await fireEvent.click(replay);
    await waitFor(() => expect(kept).not.toBeInTheDocument());
    await expect(replay).toHaveFocus();
    await expect(redo).toBeEnabled();
  },
};

export const ConflictReplacesOpenAlert: Story = {
  args: { direction: "redo", failingReplay: true },
  globals: { locale: "en-US" },
  play: async ({ canvas, canvasElement }) => {
    const screen = within(canvasElement.ownerDocument.body);
    const replay = await canvas.findByRole("button", {
      name: "Replay from host",
    });

    replay.focus();
    await userEvent.keyboard("{Enter}");
    const alert = await screen.findByRole("dialog", { name: "Redo" });

    // The retry reaches the conflict, whose prompt replaces the alert.
    await fireEvent.click(
      canvas.getByRole("button", { name: "Toggle replay failure" }),
    );
    await fireEvent.click(replay);
    await waitFor(() => expect(alert).not.toBeInTheDocument());
    const prompt = await screen.findByRole("dialog", {
      name: "A conflict blocks history replay",
    });
    await expect(screen.getAllByRole("dialog")).toHaveLength(1);
    await expect(
      within(prompt).getByRole("button", { name: "Cancel" }),
    ).toHaveFocus();

    await userEvent.keyboard("{Escape}");
    await expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    await expect(replay).toHaveFocus();
  },
};

export const LegacyAlertRemountsForNewerConflict: Story = {
  args: {
    direction: "undo",
    scenario: "paste-undo",
    secondReplay: "workbook",
    legacyModel: true,
  },
  globals: { locale: "en-US" },
  play: async ({ canvas, canvasElement }) => {
    const screen = within(canvasElement.ownerDocument.body);
    const replay = await canvas.findByRole("button", {
      name: "Replay from host",
    });

    replay.focus();
    await userEvent.keyboard("{Enter}");
    const first = await screen.findByRole("dialog", {
      name: "A conflict blocks history replay",
    });
    await expect(
      within(first).getByRole("button", { name: "OK" }),
    ).toHaveFocus();
    await expect(first).toHaveAccessibleDescription(/blocks this paste/);

    // A newer conflict mounts its own alert, which takes the focus again.
    await fireEvent.click(
      canvas.getByRole("button", {
        name: "Replay a newer blocked paste from host",
      }),
    );
    await waitFor(() => expect(first).not.toBeInTheDocument());
    const second = await screen.findByRole("dialog", {
      name: "A conflict blocks history replay",
    });
    await expect(second).toHaveTextContent("blocks this paste");
    await expect(second).toHaveAccessibleDescription(/blocks this paste/);
    await expect(
      within(second).getByRole("button", { name: "OK" }),
    ).toHaveFocus();

    await userEvent.click(within(second).getByRole("button", { name: "OK" }));
    await expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    await expect(replay).toHaveFocus();
  },
};

export const NewestDialogWins: Story = {
  args: { direction: "undo", scenario: "paste-undo", legacyModel: true },
  globals: { locale: "en-US" },
  play: async ({ canvas, canvasElement }) => {
    const screen = within(canvasElement.ownerDocument.body);
    const replay = await canvas.findByRole("button", {
      name: "Replay from host",
    });

    await userEvent.click(replay);
    const conflict = await screen.findByRole("dialog", {
      name: "A conflict blocks history replay",
    });

    // An ordinary alert opened later replaces the conflict alert.
    await fireEvent.click(
      canvas.getByRole("button", { name: "Show an insert error from host" }),
    );
    await waitFor(() => expect(conflict).not.toBeInTheDocument());
    const insertError = await screen.findByRole("dialog", {
      name: "Failed to insert columns",
    });
    await expect(screen.getAllByRole("dialog")).toHaveLength(1);
    await userEvent.click(
      within(insertError).getByRole("button", { name: "OK" }),
    );
    await expect(screen.queryByRole("dialog")).not.toBeInTheDocument();

    // The conflict was only dismissed: a retry from the host shows it again.
    await userEvent.click(replay);
    await expect(
      await screen.findByRole("dialog", {
        name: "A conflict blocks history replay",
      }),
    ).toHaveTextContent("blocks this paste");
  },
};

export const EditErrorClosesWhenWorkbookContextChanges: Story = {
  args: { direction: "undo" },
  globals: { locale: "en-US" },
  play: async ({ canvas, canvasElement }) => {
    const screen = within(canvasElement.ownerDocument.body);
    const insertError = await canvas.findByRole("button", {
      name: "Show an insert error from host",
    });
    const readOnly = canvas.getByRole("button", { name: "Toggle read-only" });
    const switchWorkbook = canvas.getByRole("button", {
      name: "Switch workbook",
    });

    // An error about an edit closes with the workbook it is about, like the
    // dialogs about a history replay.
    for (const change of [readOnly, switchWorkbook]) {
      insertError.focus();
      await userEvent.keyboard("{Enter}");
      const alert = await screen.findByRole("dialog", {
        name: "Failed to insert columns",
      });
      await expect(
        within(alert).getByRole("button", { name: "OK" }),
      ).toHaveFocus();
      await fireEvent.click(change);
      await waitFor(() => expect(alert).not.toBeInTheDocument());
      await expect(insertError).toHaveFocus();

      await fireEvent.click(change);
      await expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    }
  },
};

export const OpeningDialogClosesOtherWidgetDialogs: Story = {
  args: { direction: "undo", scenario: "paste-undo" },
  globals: { locale: "en-US" },
  play: async ({ canvas, canvasElement }) => {
    const screen = within(canvasElement.ownerDocument.body);
    const replay = await canvas.findByRole("button", {
      name: "Replay from host",
    });
    const openNumberFormat = canvas.getByRole("button", {
      name: "Open number format from host",
    });

    await userEvent.click(replay);
    const prompt = await screen.findByRole("dialog", {
      name: "A conflict blocks history replay",
    });

    // Opening the number format picker closes the conflict prompt.
    await fireEvent.click(openNumberFormat);
    await waitFor(() => expect(prompt).not.toBeInTheDocument());
    const numberFormat = await screen.findByRole("dialog", {
      name: "Custom number format",
    });
    await expect(screen.getAllByRole("dialog")).toHaveLength(1);

    // A blocked replay from the host closes the picker in turn.
    await fireEvent.click(replay);
    await waitFor(() => expect(numberFormat).not.toBeInTheDocument());
    const retried = await screen.findByRole("dialog", {
      name: "A conflict blocks history replay",
    });
    await expect(screen.getAllByRole("dialog")).toHaveLength(1);
    await expect(
      within(retried).getByRole("button", { name: "Cancel" }),
    ).toHaveFocus();

    // The picker that had the focus is gone, so it goes back to the workbook.
    await userEvent.keyboard("{Escape}");
    await expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    await waitFor(() =>
      expect(
        canvasElement.querySelector(".ic-workbook-container"),
      ).toHaveFocus(),
    );
  },
};

export const BatchedRequestsKeepTheLatestDialog: Story = {
  args: { direction: "undo", scenario: "paste-undo", hostControls: true },
  globals: { locale: "en-US" },
  play: async ({ canvas, canvasElement }) => {
    const screen = within(canvasElement.ownerDocument.body);
    const requests = [
      {
        button: "Open format then replay in one event",
        dialog: "A conflict blocks history replay",
        dismissWithRedo: true,
      },
      {
        button: "Replay then open format in one event",
        dialog: "Custom number format",
      },
    ];
    for (const request of requests) {
      await userEvent.click(
        await canvas.findByRole("button", { name: request.button }),
      );
      const dialog = await screen.findByRole("dialog", {
        name: request.dialog,
      });
      await expect(screen.getAllByRole("dialog")).toEqual([dialog]);
      await waitFor(() =>
        expect(dialog.contains(canvasElement.ownerDocument.activeElement)).toBe(
          true,
        ),
      );
      if (request.dismissWithRedo) {
        await fireEvent.click(
          canvas.getByRole("button", { name: "Redo from host" }),
        );
      } else {
        await userEvent.keyboard("{Escape}");
      }
      await expect(dialog).not.toBeInTheDocument();
    }
  },
};

export const WorkbooksSharingAPortalKeepSeparateDialogs: Story = {
  args: { direction: "undo", scenario: "paste-undo" },
  globals: { locale: "en-US" },
  render: (args) => (
    <div
      style={{
        display: "grid",
        gridTemplateColumns: "repeat(2, minmax(0, 1fr))",
      }}
    >
      <section aria-label="Peer A">
        <HistoryConflictHarness {...args} />
      </section>
      <section aria-label="Peer B">
        <HistoryConflictHarness {...args} />
      </section>
    </div>
  ),
  play: async ({ canvas, canvasElement }) => {
    const screen = within(canvasElement.ownerDocument.body);
    const peerA = within(await canvas.findByRole("region", { name: "Peer A" }));
    const peerB = within(canvas.getByRole("region", { name: "Peer B" }));
    await userEvent.click(
      peerA.getByRole("button", { name: "Replay from host" }),
    );
    const conflict = await screen.findByRole("dialog", {
      name: "A conflict blocks history replay",
    });

    await fireEvent.click(
      peerB.getByRole("button", { name: "Open number format from host" }),
    );
    const format = await screen.findByRole("dialog", {
      name: "Custom number format",
    });
    await expect(conflict).toBeInTheDocument();
    await userEvent.keyboard("{Escape}");
    await expect(format).not.toBeInTheDocument();
    await expect(conflict).toBeInTheDocument();

    await userEvent.click(
      within(conflict).getByRole("button", { name: "Cancel" }),
    );
    await expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  },
};

export const ReplacingTheAdvancedColorPickerClosesItsSwatches: Story = {
  args: { direction: "undo", scenario: "paste-undo" },
  globals: { locale: "en-US" },
  play: async ({ canvas, canvasElement }) => {
    const screen = within(canvasElement.ownerDocument.body);
    await userEvent.click(
      await canvas.findByRole("button", { name: "Font color" }),
    );
    await userEvent.click(
      await screen.findByRole("button", { name: "Add new color" }),
    );
    const advanced = await screen.findByRole("dialog", {
      name: /^Color Picker$/,
    });
    await userEvent.click(
      within(advanced).getByRole("button", { name: "Cancel" }),
    );
    const swatches = await screen.findByRole("dialog", {
      name: "Add new color",
    });
    await expect(
      within(swatches).getByRole("button", { name: "Default" }),
    ).toHaveFocus();
    await userEvent.click(
      within(swatches).getByRole("button", { name: "Add new color" }),
    );
    const reopened = await screen.findByRole("dialog", {
      name: /^Color Picker$/,
    });
    await waitFor(() =>
      expect(
        within(reopened).getByRole("textbox", { name: "Hex" }),
      ).toHaveFocus(),
    );

    await fireEvent.click(
      canvas.getByRole("button", { name: "Replay from host" }),
    );
    const conflict = await screen.findByRole("dialog", {
      name: "A conflict blocks history replay",
    });
    await expect(screen.getAllByRole("dialog")).toEqual([conflict]);
    await expect(
      within(conflict).getByRole("button", { name: "Cancel" }),
    ).toHaveFocus();
    await userEvent.keyboard("{Escape}");
    await expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    await waitFor(() =>
      expect(
        canvasElement.querySelector(".ic-workbook-container"),
      ).toHaveFocus(),
    );
  },
};

export const EditDialogsCloseWithTheirWorkbookContext: Story = {
  args: { direction: "undo", hostControls: true },
  globals: { locale: "en-US" },
  play: async ({ canvas, canvasElement }) => {
    const screen = within(canvasElement.ownerDocument.body);
    const openFormat = await canvas.findByRole("button", {
      name: "Open number format from host",
    });
    const openLink = canvas.getByRole("button", {
      name: "Open link from host",
    });
    const toggleReadOnly = canvas.getByRole("button", {
      name: "Toggle read-only",
    });
    const switchWorkbook = canvas.getByRole("button", {
      name: "Switch workbook",
    });
    const readCells = canvas.getByRole("button", {
      name: "Read selected cells",
    });
    const readback = canvas.getByLabelText("Selected cell values");

    await userEvent.click(readCells);
    const before = readback.textContent;
    for (const change of [switchWorkbook, toggleReadOnly]) {
      await userEvent.click(openFormat);
      const format = await screen.findByRole("dialog", {
        name: "Custom number format",
      });
      const formatInput = within(format).getByRole("textbox");
      await userEvent.clear(formatInput);
      await userEvent.type(formatInput, "0.00000");

      await fireEvent.click(change);
      await expect(format).not.toBeInTheDocument();
      await fireEvent.click(change);
      await expect(screen.queryByRole("dialog")).not.toBeInTheDocument();

      await userEvent.click(openLink);
      const link = await screen.findByRole("dialog", { name: "Add link" });
      await userEvent.type(
        within(link).getByPlaceholderText("URL"),
        "https://example.com/",
      );
      await fireEvent.click(change);
      await expect(link).not.toBeInTheDocument();
      await fireEvent.click(change);
      await expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    }
    await userEvent.click(readCells);
    await expect(readback.textContent).toEqual(before);

    await userEvent.click(openFormat);
    const format = await screen.findByRole("dialog", {
      name: "Custom number format",
    });
    const formatInput = within(format).getByRole("textbox");
    await userEvent.clear(formatInput);
    await userEvent.type(formatInput, "0.00000");
    await userEvent.click(within(format).getByRole("button", { name: "Save" }));
    await userEvent.click(readCells);
    await expect(readback).toHaveTextContent('"format":"0.00000"');

    await userEvent.click(openLink);
    const link = await screen.findByRole("dialog", { name: "Add link" });
    await userEvent.type(
      within(link).getByPlaceholderText("URL"),
      "https://example.com/",
    );
    await userEvent.click(within(link).getByRole("button", { name: "Save" }));
    await userEvent.click(readCells);
    await expect(readback).toHaveTextContent('"target":"https://example.com/"');

    await userEvent.click(openLink);
    const editLink = await screen.findByRole("dialog", { name: "Edit link" });
    await userEvent.click(
      within(editLink).getByRole("button", { name: "Delete" }),
    );
    await userEvent.click(readCells);
    await expect(readback).not.toHaveTextContent(
      '"target":"https://example.com/"',
    );
  },
};

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (error: Error) => void;
  const promise = new Promise<T>((resolvePromise, rejectPromise) => {
    resolve = resolvePromise;
    reject = rejectPromise;
  });
  return { promise, resolve, reject };
}

function afterClipboardCompletion() {
  return new Promise<void>((resolve) =>
    requestAnimationFrame(() => requestAnimationFrame(() => resolve())),
  );
}

export const PendingPasteStaysWithItsEditableContext: Story = {
  args: { direction: "undo", hostControls: true },
  globals: { locale: "en-US" },
  play: async ({ canvas, canvasElement }) => {
    const screen = within(canvasElement.ownerDocument.body);
    const paste = await canvas.findByRole("button", {
      name: "Paste from host",
    });
    const switchWorkbook = canvas.getByRole("button", {
      name: "Switch workbook",
    });
    const toggleReadOnly = canvas.getByRole("button", {
      name: "Toggle read-only",
    });
    const toggleMount = canvas.getByRole("button", {
      name: "Toggle workbook mount",
    });
    const readCells = canvas.getByRole("button", {
      name: "Read selected cells",
    });
    const readback = canvas.getByLabelText("Selected cell values");
    let clipboardRead = deferred<ClipboardItem[]>();
    let textRead = deferred<string>();
    const read = fn(() => clipboardRead.promise);
    const readText = fn(() => textRead.promise);
    const clipboardProperty = Object.getOwnPropertyDescriptor(
      navigator,
      "clipboard",
    );

    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { read, readText },
    });
    try {
      await userEvent.click(readCells);
      const before = readback.textContent;
      await userEvent.click(paste);
      clipboardRead.reject(new Error("Rich clipboard unavailable"));
      await waitFor(() => expect(readText).toHaveBeenCalledTimes(1));

      await userEvent.click(switchWorkbook);
      await userEvent.click(
        canvas.getByRole("button", { name: "Show an insert error from host" }),
      );
      const insertError = await screen.findByRole("dialog", {
        name: "Failed to insert columns",
      });
      textRead.reject(new Error("Clipboard permission refused"));
      await afterClipboardCompletion();
      await expect(insertError).toBeInTheDocument();
      await userEvent.keyboard("{Escape}");

      // Coming back to the same model cannot revive the original request.
      clipboardRead = deferred<ClipboardItem[]>();
      await userEvent.click(paste);
      await userEvent.click(switchWorkbook);
      await userEvent.click(switchWorkbook);
      clipboardRead.resolve([
        {
          presentationStyle: "unspecified",
          types: ["text/plain"],
          getType: async () => new Blob(["Stale rich clipboard text"]),
        },
      ]);
      await afterClipboardCompletion();

      clipboardRead = deferred<ClipboardItem[]>();
      textRead = deferred<string>();
      await userEvent.click(paste);
      clipboardRead.reject(new Error("Rich clipboard unavailable"));
      await waitFor(() => expect(readText).toHaveBeenCalledTimes(2));
      await userEvent.click(toggleReadOnly);
      await userEvent.click(toggleReadOnly);
      textRead.resolve("Stale plain clipboard text");
      await afterClipboardCompletion();

      clipboardRead = deferred<ClipboardItem[]>();
      await userEvent.click(paste);
      await userEvent.click(toggleMount);
      clipboardRead.reject(
        new Error("Clipboard permission refused after unmount"),
      );
      await afterClipboardCompletion();
      await expect(readText).toHaveBeenCalledTimes(2);
      await userEvent.click(toggleMount);
      await userEvent.click(readCells);
      await expect(readback.textContent).toEqual(before);
      await expect(screen.queryByRole("dialog")).not.toBeInTheDocument();

      clipboardRead = deferred<ClipboardItem[]>();
      textRead = deferred<string>();
      await userEvent.click(paste);
      clipboardRead.reject(new Error("Rich clipboard unavailable"));
      await waitFor(() => expect(readText).toHaveBeenCalledTimes(3));
      textRead.resolve("Current clipboard text");
      await afterClipboardCompletion();
      await userEvent.click(readCells);
      await expect(readback).toHaveTextContent("Current clipboard text");

      clipboardRead = deferred<ClipboardItem[]>();
      textRead = deferred<string>();
      await userEvent.click(paste);
      clipboardRead.reject(new Error("Rich clipboard unavailable"));
      await waitFor(() => expect(readText).toHaveBeenCalledTimes(4));
      textRead.reject(new Error("Clipboard permission refused"));
      await expect(
        await screen.findByRole("dialog", { name: "Cannot paste" }),
      ).toBeInTheDocument();
    } finally {
      if (clipboardProperty) {
        Object.defineProperty(navigator, "clipboard", clipboardProperty);
      } else {
        Reflect.deleteProperty(navigator, "clipboard");
      }
    }
  },
};

export const ToolbarFormatPickerYieldsToWorkbookDialogs: Story = {
  args: { direction: "undo", scenario: "paste-undo", hostControls: true },
  globals: { locale: "en-US" },
  play: async ({ canvas, canvasElement }) => {
    const screen = within(canvasElement.ownerDocument.body);
    const formatButton = await canvas.findByRole("button", { name: "123" });
    const openToolbarPicker = async () => {
      await userEvent.click(formatButton);
      await userEvent.click(
        await screen.findByRole("menuitemradio", { name: "Custom" }),
      );
      const picker = await screen.findByRole("dialog", {
        name: "Custom number format",
      });
      await waitFor(() =>
        expect(within(picker).getByRole("textbox")).toHaveFocus(),
      );
      return picker;
    };

    // A blocked replay from the host replaces the toolbar's own picker.
    const picker = await openToolbarPicker();
    await fireEvent.click(
      canvas.getByRole("button", { name: "Replay from host" }),
    );
    await waitFor(() => expect(picker).not.toBeInTheDocument());
    const conflict = await screen.findByRole("dialog", {
      name: "A conflict blocks history replay",
    });
    await expect(screen.getAllByRole("dialog")).toEqual([conflict]);
    await userEvent.keyboard("{Escape}");
    await expect(screen.queryByRole("dialog")).not.toBeInTheDocument();

    // Closing the picker puts the focus back on the toolbar button.
    await openToolbarPicker();
    await userEvent.keyboard("{Escape}");
    await expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    await waitFor(() => expect(formatButton).toHaveFocus());

    // Saving also restores the trigger even if the grid had focus first.
    workbookContainer(canvasElement).focus();
    const savePicker = await openToolbarPicker();
    const formatInput = within(savePicker).getByRole("textbox");
    await userEvent.clear(formatInput);
    await userEvent.type(formatInput, "0.00");
    await userEvent.click(
      within(savePicker).getByRole("button", { name: "Save" }),
    );
    await waitFor(() => expect(formatButton).toHaveFocus());
    await expect(savePicker).not.toBeInTheDocument();

    // A change of workbook closes it, so it cannot format the other one.
    const switchWorkbook = canvas.getByRole("button", {
      name: "Switch workbook",
    });
    const stale = await openToolbarPicker();
    await fireEvent.click(switchWorkbook);
    await expect(stale).not.toBeInTheDocument();
    await fireEvent.click(switchWorkbook);
    await expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  },
};

export const HostAndWorkbookDialogsAreExclusive: Story = {
  args: { direction: "undo", scenario: "paste-undo", hostControls: true },
  globals: { locale: "en-US" },
  play: async ({ canvas, canvasElement }) => {
    const screen = within(canvasElement.ownerDocument.body);
    const openHostConfirm = await canvas.findByRole("button", {
      name: "Open host confirm",
    });
    const replay = canvas.getByRole("button", { name: "Replay from host" });

    // A workbook dialog closes the host's dialog in the same portal root.
    await userEvent.click(openHostConfirm);
    const host = await screen.findByRole("dialog", { name: "Host confirm" });
    await fireEvent.click(replay);
    const conflict = await screen.findByRole("dialog", {
      name: "A conflict blocks history replay",
    });
    await waitFor(() => expect(host).not.toBeInTheDocument());
    await expect(screen.getAllByRole("dialog")).toEqual([conflict]);

    // And the host's dialog closes the workbook's.
    await fireEvent.click(openHostConfirm);
    const replacement = await screen.findByRole("dialog", {
      name: "Host confirm",
    });
    await waitFor(() => expect(conflict).not.toBeInTheDocument());
    await expect(screen.getAllByRole("dialog")).toEqual([replacement]);
    await userEvent.click(
      within(replacement).getByRole("button", { name: "Cancel" }),
    );
    await expect(screen.queryByRole("dialog")).not.toBeInTheDocument();

    // The closed conflict prompt released the workbook: its next dialog puts
    // the focus back where it was when it opened.
    const openFormat = canvas.getByRole("button", {
      name: "Open number format from host",
    });
    await userEvent.click(openFormat);
    const format = await screen.findByRole("dialog", {
      name: "Custom number format",
    });
    await waitFor(() =>
      expect(within(format).getByRole("textbox")).toHaveFocus(),
    );
    await userEvent.keyboard("{Escape}");
    await expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    await waitFor(() => expect(openFormat).toHaveFocus());
  },
};

export const ColorSwatchesCloseForWorkbookDialogs: Story = {
  args: { direction: "undo", scenario: "paste-undo", hostControls: true },
  globals: { locale: "en-US" },
  play: async ({ canvas, canvasElement }) => {
    const screen = within(canvasElement.ownerDocument.body);
    const fontColor = await canvas.findByRole("button", { name: "Font color" });

    // A blocked replay from the host closes the swatches.
    await userEvent.click(fontColor);
    const swatches = await screen.findByRole("dialog", {
      name: "Add new color",
    });
    await fireEvent.click(
      canvas.getByRole("button", { name: "Replay from host" }),
    );
    const conflict = await screen.findByRole("dialog", {
      name: "A conflict blocks history replay",
    });
    await waitFor(() => expect(swatches).not.toBeInTheDocument());
    await expect(screen.getAllByRole("dialog")).toEqual([conflict]);
    await userEvent.keyboard("{Escape}");
    await expect(screen.queryByRole("dialog")).not.toBeInTheDocument();

    const openHostConfirm = canvas.getByRole("button", {
      name: "Open host confirm",
    });
    for (const advanced of [false, true]) {
      await userEvent.click(fontColor);
      const panel = await screen.findByRole("dialog", {
        name: "Add new color",
      });
      if (advanced) {
        await userEvent.click(
          within(panel).getByRole("button", { name: "Add new color" }),
        );
        await screen.findByRole("dialog", { name: "Color Picker" });
      }
      await fireEvent.click(openHostConfirm);
      const host = await screen.findByRole("dialog", { name: "Host confirm" });
      await waitFor(() =>
        expect(screen.getAllByRole("dialog")).toEqual([host]),
      );
      await userEvent.click(
        within(host).getByRole("button", { name: "Cancel" }),
      );
      await expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    }

    // A change of workbook also closes them.
    const switchWorkbook = canvas.getByRole("button", {
      name: "Switch workbook",
    });
    await userEvent.click(fontColor);
    const stale = await screen.findByRole("dialog", { name: "Add new color" });
    await fireEvent.click(switchWorkbook);
    await expect(stale).not.toBeInTheDocument();
    await fireEvent.click(switchWorkbook);
    await expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  },
};

export const SheetDeleteConfirmDeletesItsOwnSheet: Story = {
  args: { direction: "undo", hostControls: true },
  globals: { locale: "en-US" },
  play: async ({ canvas, canvasElement }) => {
    const screen = within(canvasElement.ownerDocument.body);
    const addSheet = await canvas.findByRole("button", { name: "Add sheet" });
    await userEvent.click(addSheet);
    await userEvent.click(addSheet);
    const sheet2 = await canvas.findByRole("tab", { name: /^Sheet2/ });
    await userEvent.click(sheet2);
    await userEvent.click(
      within(sheet2).getByRole("button", { name: "Open sheet menu" }),
    );
    await userEvent.click(
      await screen.findByRole("menuitem", { name: "Delete" }),
    );
    const confirm = await screen.findByRole("dialog", {
      name: "Are you sure?",
    });
    await expect(confirm).toHaveTextContent("Sheet2");

    // The host moves the selection while the confirmation is open.
    await fireEvent.click(
      canvas.getByRole("button", { name: "Select last sheet from host" }),
    );
    await userEvent.click(
      within(confirm).getByRole("button", { name: "Yes, delete sheet" }),
    );
    await waitFor(() =>
      expect(
        canvas.queryByRole("tab", { name: /^Sheet2/ }),
      ).not.toBeInTheDocument(),
    );
    await expect(
      canvas.getByRole("tab", { name: /^Sheet3/, selected: true }),
    ).toBeVisible();
  },
};

function clipboardItems(entries: Record<string, string>): ClipboardItem[] {
  return [
    {
      presentationStyle: "unspecified",
      types: Object.keys(entries),
      getType: async (type: string) => new Blob([entries[type] ?? ""]),
    },
  ];
}

// Serves the supplied clipboard reads until the scenario finishes.
async function withClipboard(
  read: () => Promise<ClipboardItem[]>,
  run: () => Promise<void>,
  readText: () => Promise<string> = async () => "",
) {
  const clipboardProperty = Object.getOwnPropertyDescriptor(
    navigator,
    "clipboard",
  );
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: { read, readText },
  });
  try {
    await run();
  } finally {
    if (clipboardProperty) {
      Object.defineProperty(navigator, "clipboard", clipboardProperty);
    } else {
      Reflect.deleteProperty(navigator, "clipboard");
    }
  }
}

function workbookContainer(canvas: HTMLElement) {
  const container = canvas.querySelector<HTMLElement>(".ic-workbook-container");
  if (!container) {
    throw new Error("Expected a workbook");
  }
  return container;
}

function dispatchClipboard(
  container: HTMLElement,
  kind: "copy" | "cut" | "paste",
  data = new DataTransfer(),
): DataTransfer {
  const event = new Event(kind, { bubbles: true, cancelable: true });
  Object.defineProperty(event, "clipboardData", { value: data });
  fireEvent(container, event);
  return data;
}

function renderTestWorkbook(
  model: Model,
  actions: RefObject<WorkbookActions | null>,
  workbookState = new WorkbookState(),
) {
  return (
    <div className="ic-widget" style={{ height: 480 }}>
      <Workbook ref={actions} model={model} workbookState={workbookState} />
    </div>
  );
}

function readSelectedContents(readback: HTMLElement): string[] {
  const cells: { content: string }[] = JSON.parse(readback.textContent ?? "");
  return cells.map((cell) => cell.content);
}

async function toolbarPaste(
  actions: RefObject<WorkbookActions | null>,
  entries: Record<string, string>,
  verify: () => void,
) {
  await withClipboard(
    async () => clipboardItems(entries),
    async () => {
      actions.current?.paste();
      await waitFor(verify);
    },
  );
}

export const ToolbarPasteUsesOnlyItsOwnClipboard: Story = {
  args: { direction: "undo" },
  globals: { locale: "en-US" },
  play: async ({ mount, canvasElement }) => {
    const model = new Model("Clipboard", "en", "UTC", "en");
    const actions = createRef<WorkbookActions>();
    model.setUserInput(0, 1, 1, "=1+1");
    await mount(renderTestWorkbook(model, actions));
    const container = await waitFor(() => workbookContainer(canvasElement));
    const contents = (row: number) => model.getCellContent(0, row, 1);

    const cut = dispatchClipboard(container, "cut");
    const text = cut.getData("text/plain");
    await expect(text).toBe("2");
    model.setSelectedCell(2, 1);
    await toolbarPaste(actions, { "text/plain": text }, () => {
      expect([contents(1), contents(2)]).toEqual(["=1+1", "2"]);
    });

    model.setSelectedCell(1, 1);
    const copy = dispatchClipboard(container, "copy");
    model.setSelectedCell(3, 1);
    await toolbarPaste(
      actions,
      { "text/plain": text, "text/html": copy.getData("text/html") },
      () => expect([contents(1), contents(3)]).toEqual(["=1+1", "=1+1"]),
    );

    model.setSelectedCell(5, 1);
    const blank = dispatchClipboard(container, "copy");
    await expect(blank.getData("text/plain")).toBe('""');
    model.setUserInput(0, 6, 1, "Occupied");
    model.setSelectedCell(6, 1);
    await toolbarPaste(
      actions,
      { "text/plain": blank.getData("text/plain") },
      () => expect(contents(6)).toBe(""),
    );
  },
};

export const TextOnlyToolbarPasteDoesNotMoveACut: Story = {
  args: { direction: "undo" },
  globals: { locale: "en-US" },
  play: async ({ mount, canvasElement }) => {
    const model = new Model("Text-only clipboard", "en", "UTC", "en");
    const actions = createRef<WorkbookActions>();
    model.setUserInput(0, 1, 1, "=1+1");
    await mount(renderTestWorkbook(model, actions));
    const container = await waitFor(() => workbookContainer(canvasElement));
    const cut = dispatchClipboard(container, "cut");
    model.setSelectedCell(2, 1);

    await withClipboard(
      async () => {
        throw new Error("Rich clipboard unavailable");
      },
      async () => {
        actions.current?.paste();
        await waitFor(() => expect(model.getCellContent(0, 2, 1)).toBe("2"));
        await expect(model.getCellContent(0, 1, 1)).toBe("=1+1");
      },
      async () => cut.getData("text/plain"),
    );
  },
};

export const TextOnlyToolbarPasteUsesCurrentText: Story = {
  args: { direction: "undo" },
  globals: { locale: "en-US" },
  play: async ({ mount, canvasElement }) => {
    const model = new Model("Text-only clipboard", "en", "UTC", "en");
    const actions = createRef<WorkbookActions>();
    model.setUserInput(0, 1, 1, "=1+1");
    const pasteCsvText = fn(model.pasteCsvText.bind(model));
    Object.defineProperty(model, "pasteCsvText", { value: pasteCsvText });
    await mount(renderTestWorkbook(model, actions));
    const container = await waitFor(() => workbookContainer(canvasElement));
    dispatchClipboard(container, "copy");

    for (const [index, text] of ["2", "2 ", "2\t"].entries()) {
      const row = index + 2;
      model.setSelectedCell(row, 1);
      await withClipboard(
        async () => {
          throw new Error("Rich clipboard unavailable");
        },
        async () => {
          actions.current?.paste();
          await waitFor(() =>
            expect(pasteCsvText).toHaveBeenCalledTimes(index + 1),
          );
          await expect(pasteCsvText).toHaveBeenLastCalledWith(
            { sheet: 0, row, column: 1, width: 1, height: 1 },
            text,
          );
          await expect(model.getCellContent(0, row, 1)).not.toBe("=1+1");
        },
        async () => text,
      );
    }
    await expect(model.getCellContent(0, 1, 1)).toBe("=1+1");
  },
};

export const OlderWasmPastesPendingCutAsText: Story = {
  args: { direction: "undo" },
  globals: { locale: "en-US" },
  play: async ({ mount, canvasElement }) => {
    const model = new Model("Older clipboard WASM", "en", "UTC", "en");
    const actions = createRef<WorkbookActions>();
    Object.defineProperty(model, "captureWorkbookClipboard", {
      value: undefined,
    });
    Object.defineProperty(model, "pasteCutFromClipboardIfCurrent", {
      value: undefined,
    });
    model.setUserInput(0, 1, 1, "=SEQUENCE(2)");
    model.setSelectedRange(1, 1, 2, 1);
    await mount(renderTestWorkbook(model, actions));
    const container = await waitFor(() => workbookContainer(canvasElement));
    const cut = dispatchClipboard(container, "cut");
    model.setUserInput(0, 2, 1, "Peer edit");
    model.setSelectedCell(1, 3);

    dispatchClipboard(container, "paste", cut);
    await expect(model.getCellContent(0, 1, 3)).toBe("1");
    await expect(model.getCellContent(0, 2, 3)).toBe("2");
    await expect(model.getCellContent(0, 2, 1)).toBe("Peer edit");
  },
};

export const OlderWasmPastesForeignCopyAsText: Story = {
  args: { direction: "undo" },
  globals: { locale: "en-US" },
  play: async ({ mount, canvasElement }) => {
    const source = new Model("Other workbook", "en", "UTC", "en");
    source.setUserInput(0, 1, 1, "=1+1");
    const copy = new DataTransfer();
    writeWorkbookClipboard(copy, source, false);
    await expect(
      JSON.parse(copy.getData(workbookClipboardMimeType)).copy,
    ).toBeDefined();

    const model = new Model("Older clipboard WASM", "en", "UTC", "en");
    const actions = createRef<WorkbookActions>();
    Object.defineProperty(model, "pastePortableClipboard", {
      value: undefined,
    });
    await mount(renderTestWorkbook(model, actions));
    const container = await waitFor(() => workbookContainer(canvasElement));
    const screen = within(canvasElement.ownerDocument.body);
    model.setSelectedCell(2, 1);
    dispatchClipboard(container, "paste", copy);
    await expect(model.getCellContent(0, 2, 1)).toBe("2");
    await expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  },
};

function ReadOnlyEditorHarness({
  model,
  beforeReadOnly,
}: {
  model: Model;
  beforeReadOnly?: () => void;
}) {
  const [canEdit, setCanEdit] = useState(true);
  return (
    <>
      <button
        type="button"
        onClick={() => {
          if (canEdit) {
            beforeReadOnly?.();
          }
          setCanEdit(!canEdit);
        }}
      >
        Toggle read-only from host
      </button>
      <div style={{ height: 480, position: "relative" }}>
        <IronCalc model={model} canEdit={canEdit} />
      </div>
    </>
  );
}

export const HostReadOnlyTransitionDiscardsBothDrafts: Story = {
  args: { direction: "undo" },
  globals: { locale: "en-US" },
  play: async ({ mount, canvasElement, canvas }) => {
    const model = new Model("Read-only editor", "en", "UTC", "en");
    model.setUserInput(0, 1, 1, "Saved");
    model.flushSendQueue();
    const emptyQueue = model.flushSendQueue();
    await mount(<ReadOnlyEditorHarness model={model} />);
    const toggle = await canvas.findByRole("button", {
      name: "Toggle read-only from host",
    });
    const container = await waitFor(() => workbookContainer(canvasElement));
    const formula = container.querySelector<HTMLTextAreaElement>(
      ".ic-formula-bar-editor-wrapper textarea",
    );
    const cell = container.querySelector<HTMLTextAreaElement>(
      ".ic-worksheet-editor-wrapper textarea",
    );
    if (!formula || !cell) {
      throw new Error("Expected both workbook editors");
    }

    await userEvent.click(formula);
    await userEvent.clear(formula);
    await userEvent.type(formula, "Formula bar draft");
    await expect(formula).toHaveValue("Formula bar draft");
    fireEvent.click(toggle);
    await waitFor(() => expect(formula).toBeDisabled());
    await expect(model.getCellContent(0, 1, 1)).toBe("Saved");

    fireEvent.click(toggle);
    await waitFor(() => expect(formula).toBeEnabled());
    container.focus();
    await userEvent.keyboard("Cell draft");
    await expect(cell).toHaveValue("Cell draft");
    fireEvent.click(toggle);
    await waitFor(() => expect(cell).toBeDisabled());
    await expect(model.getCellContent(0, 1, 1)).toBe("Saved");
    await expect(model.flushSendQueue()).toEqual(emptyQueue);
    await expect(model.getSelectedView()).toMatchObject({
      sheet: 0,
      row: 1,
      column: 1,
    });
  },
};

function readOnlyAfterSheetChange(
  editor: "formula-bar" | "cell",
  change: "move" | "hide" | "delete",
): Story {
  return {
    args: { direction: "undo" },
    globals: { locale: "en-US" },
    play: async ({ mount, canvasElement, canvas }) => {
      const model = new Model("Read-only sheet identity", "en", "UTC", "en");
      model.newSheet();
      model.setUserInput(1, 1, 1, "Saved");
      model.newSheet();
      model.setUserInput(2, 1, 1, "Other sheet");
      model.setSelectedSheet(1);
      const sourceId = model.getWorksheetsProperties()[1].instance_id;
      model.flushSendQueue();
      const emptyQueue = model.flushSendQueue();
      let sourceBeforeChange = "";

      await mount(
        <ReadOnlyEditorHarness
          model={model}
          beforeReadOnly={() => {
            sourceBeforeChange = model.getCellContent(1, 1, 1);
            model.setSelectedSheet(0);
            if (change === "move") {
              model.moveSheet(1, 2);
            } else if (change === "hide") {
              model.hideSheet(1);
              // Cover both keeping a visible tab and recovering a hidden view.
              model.setSelectedSheet(editor === "cell" ? 1 : 0);
            } else {
              model.deleteSheet(1);
            }
            model.flushSendQueue();
          }}
        />,
      );
      const container = await waitFor(() => workbookContainer(canvasElement));
      const selector =
        editor === "formula-bar"
          ? ".ic-formula-bar-editor-wrapper textarea"
          : ".ic-worksheet-editor-wrapper textarea";
      const textarea = container.querySelector<HTMLTextAreaElement>(selector);
      if (!textarea) {
        throw new Error("Expected the workbook editor");
      }
      if (editor === "formula-bar") {
        await userEvent.click(textarea);
        await userEvent.clear(textarea);
        await userEvent.type(textarea, "Draft");
      } else {
        container.focus();
        await userEvent.keyboard("Draft");
      }
      await expect(textarea).toHaveValue("Draft");
      await expect(textarea).toHaveFocus();

      fireEvent.click(
        canvas.getByRole("button", { name: "Toggle read-only from host" }),
      );
      await waitFor(() => expect(textarea).toBeDisabled());
      await expect(container).toHaveFocus();
      await expect(sourceBeforeChange).toBe("Saved");
      const sheets = model.getWorksheetsProperties();
      const selected = model.getSelectedSheet();
      const source = sheets.findIndex(
        (sheet) => sheet.instance_id === sourceId,
      );
      await expect(selected).toBe(change === "move" ? 2 : 0);
      await expect(sheets[selected].state).toBe("visible");
      if (source >= 0) {
        await expect(model.getCellContent(source, 1, 1)).toBe("Saved");
      }
      await expect(model.getCellContent(change === "hide" ? 2 : 1, 1, 1)).toBe(
        "Other sheet",
      );
      await expect(model.flushSendQueue()).toEqual(emptyQueue);
    },
  };
}

export const ReadOnlyAfterMovingFormulaBarSheet = readOnlyAfterSheetChange(
  "formula-bar",
  "move",
);
export const ReadOnlyAfterHidingFormulaBarSheet = readOnlyAfterSheetChange(
  "formula-bar",
  "hide",
);
export const ReadOnlyAfterDeletingFormulaBarSheet = readOnlyAfterSheetChange(
  "formula-bar",
  "delete",
);
export const ReadOnlyAfterMovingCellEditorSheet = readOnlyAfterSheetChange(
  "cell",
  "move",
);
export const ReadOnlyAfterHidingCellEditorSheet = readOnlyAfterSheetChange(
  "cell",
  "hide",
);
export const ReadOnlyAfterDeletingCellEditorSheet = readOnlyAfterSheetChange(
  "cell",
  "delete",
);

// Another user moves or deletes the sheet of the cell being edited, then the
// user presses Enter or Escape. The draft goes to the edited sheet wherever
// it now is, or nowhere: it never lands on the sheet that took its index.
function editAfterSheetChange(
  change: "move" | "delete",
  key: "{Enter}" | "{Escape}",
): Story {
  return {
    args: { direction: "undo" },
    globals: { locale: "en-US" },
    play: async ({ mount, canvasElement }) => {
      const model = new Model("Edited sheet identity", "en", "UTC", "en");
      const actions = createRef<WorkbookActions>();
      const workbookState = new WorkbookState();
      model.newSheet();
      model.setUserInput(1, 1, 1, "Other sheet");
      model.newSheet();
      model.setUserInput(2, 1, 1, "Saved");
      model.setSelectedSheet(2);
      const [, other, source] = model
        .getWorksheetsProperties()
        .map((sheet) => sheet.instance_id);
      await mount(
        <div className="ic-widget" style={{ height: 480 }}>
          <Workbook ref={actions} model={model} workbookState={workbookState} />
        </div>,
      );
      const container = await waitFor(() => workbookContainer(canvasElement));
      const screen = within(canvasElement.ownerDocument.body);
      const editor = container.querySelector<HTMLTextAreaElement>(
        ".ic-worksheet-editor-wrapper textarea",
      );
      if (!editor) {
        throw new Error("Expected the cell editor");
      }
      container.focus();
      await userEvent.keyboard("Draft");
      await expect(editor).toHaveValue("Draft");
      await expect(editor).toHaveFocus();

      // The edited sheet was the last one: its old index now names another
      // sheet, or no sheet at all
      if (change === "move") {
        model.moveSheet(2, 0);
      } else {
        model.deleteSheet(2);
      }
      actions.current?.refresh();
      await userEvent.keyboard(key);

      await waitFor(() => expect(workbookState.getEditingCell()).toBeNull());
      await expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
      const sheets = model.getWorksheetsProperties();
      const index = (id: string | undefined) =>
        sheets.findIndex((sheet) => sheet.instance_id === id);
      await expect(model.getCellContent(index(other), 1, 1)).toBe(
        "Other sheet",
      );
      await expect(sheets[model.getSelectedSheet()].state).toBe("visible");
      if (change === "delete") {
        await expect(index(source)).toBe(-1);
        await expect(
          sheets.map((_, sheet) => model.getCellContent(sheet, 1, 1)),
        ).not.toContain("Draft");
      } else if (key === "{Enter}") {
        await expect(model.getCellContent(index(source), 1, 1)).toBe("Draft");
      } else {
        await expect(model.getCellContent(index(source), 1, 1)).toBe("Saved");
        await expect(model.getSelectedSheet()).toBe(index(source));
      }
    },
  };
}

export const EnterAfterMovingEditedSheet = editAfterSheetChange(
  "move",
  "{Enter}",
);
export const EscapeAfterMovingEditedSheet = editAfterSheetChange(
  "move",
  "{Escape}",
);
export const EnterAfterDeletingEditedSheet = editAfterSheetChange(
  "delete",
  "{Enter}",
);
export const EscapeAfterDeletingEditedSheet = editAfterSheetChange(
  "delete",
  "{Escape}",
);

export const FormulaReferenceFollowsPeerSheetMove: Story = {
  args: { direction: "undo" },
  globals: { locale: "en-US" },
  play: async ({ mount, canvasElement }) => {
    const model = new Model("Moving a formula reference", "en", "UTC", "en");
    const actions = createRef<WorkbookActions>();
    model.setUserInput(0, 1, 3, "10");
    model.newSheet();
    model.setUserInput(1, 1, 3, "90");
    model.setSelectedSheet(0);
    await mount(renderTestWorkbook(model, actions));
    workbookContainer(canvasElement).focus();
    await userEvent.keyboard("={ArrowRight}");

    editAsPeer(model, (peer) => peer.moveSheet(0, 1));
    actions.current?.refresh();
    await userEvent.keyboard("{ArrowRight}{Enter}");
    await expect(model.getCellContent(1, 1, 1)).toBe("=C1");
    await expect(model.getFormattedCellValue(1, 1, 1)).toBe("10");
    await expect(model.getCellContent(0, 1, 1)).toBe("");
  },
};

function sheetPointer(container: HTMLElement, model: Model) {
  const grid = container.querySelector<HTMLElement>(
    ".ic-worksheet-sheet-container",
  );
  const canvas = grid?.querySelector("canvas");
  if (!grid || !canvas) {
    throw new Error("Expected a worksheet canvas");
  }
  // Storybook uses synthetic pointer events, which have no native capture.
  Object.defineProperty(grid, "setPointerCapture", {
    configurable: true,
    value: fn(),
  });
  const atColumn = (column: number) => {
    const sheet = model.getSelectedSheet();
    let x = headerColumnWidth;
    for (let index = 1; index < column; index++) {
      x += Math.round(model.getColumnWidth(sheet, index));
    }
    const rect = canvas.getBoundingClientRect();
    return {
      clientX: rect.left + x + 5,
      clientY: rect.top + headerRowHeight + 5,
      pointerId: 1,
      pointerType: "mouse",
    };
  };
  return { grid, atColumn };
}

export const DraggedFormulaReferenceFollowsPeerSheetMove: Story = {
  args: { direction: "undo" },
  globals: { locale: "en-US" },
  play: async ({ mount, canvasElement }) => {
    const model = new Model("Moving a dragged reference", "en", "UTC", "en");
    const actions = createRef<WorkbookActions>();
    const state = new WorkbookState();
    model.newSheet();
    model.renameSheet(1, "Source");
    model.setUserInput(1, 1, 2, "10");
    model.setUserInput(1, 1, 3, "20");
    model.setSelectedSheet(0);
    await mount(renderTestWorkbook(model, actions, state));
    const container = workbookContainer(canvasElement);
    container.focus();
    await userEvent.keyboard("=SUM(");
    model.setSelectedSheet(1);
    actions.current?.refresh();

    const { grid, atColumn } = sheetPointer(container, model);
    fireEvent.pointerDown(grid, atColumn(2));
    await expect(state.getEditingText()).toBe("=SUM(Source!B1");
    editAsPeer(model, (peer) => peer.moveSheet(1, 0));
    actions.current?.refresh();
    fireEvent.pointerMove(grid, atColumn(3));
    fireEvent.pointerUp(grid, atColumn(3));
    await expect(state.getEditingText()).toBe("=SUM(Source!B1:C1");
    await userEvent.keyboard("){Enter}");
    await expect(model.getCellContent(1, 1, 1)).toBe("=SUM(Source!B1:C1)");
    await expect(model.getFormattedCellValue(1, 1, 1)).toBe("30");
  },
};

export const DeletedFormulaReferenceCanBeReplaced: Story = {
  args: { direction: "undo" },
  globals: { locale: "en-US" },
  play: async ({ mount, canvasElement }) => {
    const model = new Model("Replacing a formula reference", "en", "UTC", "en");
    const actions = createRef<WorkbookActions>();
    const state = new WorkbookState();
    model.setUserInput(0, 1, 1, "Saved");
    model.newSheet();
    model.renameSheet(1, "Source");
    model.setUserInput(1, 1, 2, "10");
    model.setSelectedSheet(0);
    await mount(
      <>
        {renderTestWorkbook(model, actions, state)}
        <button type="button">Outside the workbook</button>
      </>,
    );
    const container = workbookContainer(canvasElement);
    const outside = within(canvasElement).getByRole("button", {
      name: "Outside the workbook",
    });
    container.focus();
    await userEvent.keyboard("=1+");
    model.setSelectedSheet(1);
    actions.current?.refresh();
    const { grid, atColumn } = sheetPointer(container, model);
    fireEvent.pointerDown(grid, atColumn(2));
    fireEvent.pointerUp(grid, atColumn(2));
    await expect(state.getEditingText()).toBe("=1+Source!B1");

    editAsPeer(model, (peer) => {
      peer.deleteSheet(1);
      peer.newSheet();
      peer.renameSheet(1, "Source");
      peer.setUserInput(1, 1, 2, "23");
    });
    actions.current?.refresh();
    await userEvent.keyboard("{Enter}{Tab}");
    await expect(state.getEditingText()).toBe("=1+#REF!");
    await expect(state.getEditingCell()?.referencedRange).toBeNull();
    await expect(model.getCellContent(0, 1, 1)).toBe("Saved");
    outside.focus();
    await expect(outside).toHaveFocus();
    await expect(state.getEditingText()).toBe("=1+#REF!");
    await expect(model.getCellContent(0, 1, 1)).toBe("Saved");

    model.setSelectedSheet(1);
    actions.current?.refresh();
    fireEvent.pointerDown(grid, atColumn(2));
    fireEvent.pointerUp(grid, atColumn(2));
    await waitFor(() => expect(state.getEditingText()).toBe("=1+Source!B1"));
    await userEvent.keyboard("{Enter}");
    await expect(model.getFormattedCellValue(0, 1, 1)).toBe("24");
  },
};

// A formula draft whose picked reference was on a sheet another user deleted.
// Without `redraw` the editor has not drawn the deletion yet.
async function draftWithDeletedReference(
  mount: () => Promise<unknown>,
  canvasElement: HTMLElement,
  model: Model,
  actions: RefObject<WorkbookActions | null>,
  state: WorkbookState,
  formula: string,
  redraw = true,
) {
  model.setUserInput(0, 1, 1, "Saved");
  model.newSheet();
  model.renameSheet(1, "Source");
  model.setUserInput(1, 1, 2, "10");
  model.setSelectedSheet(0);
  await mount();
  const container = workbookContainer(canvasElement);
  container.focus();
  await userEvent.keyboard(formula);
  model.setSelectedSheet(1);
  actions.current?.refresh();
  const pointer = sheetPointer(container, model);
  fireEvent.pointerDown(pointer.grid, pointer.atColumn(2));
  fireEvent.pointerUp(pointer.grid, pointer.atColumn(2));
  await expect(state.getEditingText()).toBe(`${formula}Source!B1`);

  editAsPeer(model, (peer) => peer.deleteSheet(1));
  if (!redraw) {
    await expect(activeCellEditor(container)).toHaveValue(
      `${formula}Source!B1`,
    );
    return container;
  }
  actions.current?.refresh();
  await expect(state.getEditingText()).toBe(`${formula}#REF!`);
  await expect(state.getEditingCell()?.missingReferenceAt).toBe(formula.length);
  await waitFor(() =>
    expect(activeCellEditor(container)).toHaveValue(`${formula}#REF!`),
  );
  return container;
}

function activeCellEditor(container: HTMLElement) {
  const editor = container.querySelector<HTMLTextAreaElement>(
    ".ic-worksheet-editor-wrapper textarea",
  );
  if (!editor) {
    throw new Error("Expected a cell editor");
  }
  return editor;
}

function formulaBarEditor(container: HTMLElement) {
  const editor = container.querySelector<HTMLTextAreaElement>(
    ".ic-formula-bar-editor-wrapper textarea",
  );
  if (!editor) {
    throw new Error("Expected the formula bar editor");
  }
  return editor;
}

// Simulate a native input without a keydown, before a scheduled redraw can
// rewrite the textarea. The native setter bypasses React's value tracker.
// Without `beforeInput` the editor has to diff the text to find the edit.
function replaceNativeSelection(
  editor: HTMLTextAreaElement,
  text: string,
  { beforeInput = true } = {},
) {
  const { value, selectionStart, selectionEnd } = editor;
  const input = { bubbles: true, inputType: "insertFromPaste", data: text };
  if (
    beforeInput &&
    !editor.dispatchEvent(
      new InputEvent("beforeinput", { ...input, cancelable: true }),
    )
  ) {
    return;
  }
  Object.getOwnPropertyDescriptor(
    HTMLTextAreaElement.prototype,
    "value",
  )?.set?.call(
    editor,
    value.slice(0, selectionStart) + text + value.slice(selectionEnd),
  );
  const caret = selectionStart + text.length;
  editor.setSelectionRange(caret, caret);
  editor.dispatchEvent(new InputEvent("input", input));
}

function appendNativeInput(
  editor: HTMLTextAreaElement,
  text: string,
  options?: { beforeInput?: boolean },
) {
  const end = editor.value.length;
  editor.setSelectionRange(end, end);
  replaceNativeSelection(editor, text, options);
}

export const DraftInputFollowsPeerReferenceChanges: Story = {
  args: { direction: "undo" },
  globals: { locale: "en-US" },
  play: async ({ mount, canvasElement }) => {
    const model = new Model("Pending formula input", "en", "UTC", "en");
    const actions = createRef<WorkbookActions>();
    const state = new WorkbookState();
    model.newSheet();
    model.renameSheet(1, "Source");
    model.setUserInput(1, 1, 2, "10");
    model.setSelectedSheet(0);
    await mount(renderTestWorkbook(model, actions, state));
    const container = workbookContainer(canvasElement);
    const editor = activeCellEditor(container);
    const pickReference = () => {
      model.setSelectedSheet(1);
      actions.current?.refresh();
      const pointer = sheetPointer(container, model);
      fireEvent.pointerDown(pointer.grid, pointer.atColumn(2));
      fireEvent.pointerUp(pointer.grid, pointer.atColumn(2));
    };
    const startFormula = async () => {
      model.setSelectedSheet(0);
      model.setSelectedCell(1, 1);
      actions.current?.refresh();
      container.focus();
      await userEvent.keyboard("=SUM(");
      pickReference();
    };
    await startFormula();
    await expect(editor).toHaveValue("=SUM(Source!B1");
    editAsPeer(model, (peer) => peer.renameSheet(1, "Data"));
    actions.current?.refresh();
    appendNativeInput(editor, ")", { beforeInput: false });
    await expect(state.getEditingText()).toBe("=SUM(Data!B1)");
    await userEvent.keyboard("{Enter}");
    await expect(model.getFormattedCellValue(0, 1, 1)).toBe("10");

    await startFormula();
    await expect(editor).toHaveValue("=SUM(Data!B1");
    fireEvent.compositionStart(editor);
    appendNativeInput(editor, "*2");
    editAsPeer(model, (peer) => peer.renameSheet(1, "Final"));
    actions.current?.refresh();
    await waitFor(() =>
      expect(
        container.querySelector(".ic-formula-bar-editor-wrapper textarea"),
      ).toHaveValue("=SUM(Final!B1"),
    );
    await expect(editor).toHaveValue("=SUM(Data!B1*2");
    appendNativeInput(editor, ")");
    fireEvent.compositionEnd(editor);
    await expect(state.getEditingText()).toBe("=SUM(Final!B1*2)");
    await userEvent.keyboard("{Enter}");
    await expect(model.getFormattedCellValue(0, 1, 1)).toBe("20");

    await startFormula();
    await expect(editor).toHaveValue("=SUM(Final!B1");
    editAsPeer(model, (peer) => peer.deleteSheet(1));
    const saved = model.getCellContent(0, 1, 1);
    actions.current?.refresh();
    appendNativeInput(editor, ")");
    await expect(editor).toHaveValue("=SUM(#REF!)");
    await userEvent.keyboard("{Enter}{Tab}");
    await expect(model.getCellContent(0, 1, 1)).toBe(saved);
    await expect(state.getEditingCell()?.missingReferenceAt).toBe(5);
    editor.setSelectionRange(5, 10);
    await userEvent.keyboard("7{Enter}");
    await expect(model.getCellContent(0, 1, 1)).toBe("=SUM(7)");
  },
};

export const FormulaBarDraftKeepsFirstInputAndCaret: Story = {
  args: { direction: "undo" },
  globals: { locale: "en-US" },
  play: async ({ mount, canvasElement }) => {
    const model = new Model("Starting in the formula bar", "en", "UTC", "en");
    const actions = createRef<WorkbookActions>();
    const state = new WorkbookState();
    model.setUserInput(0, 1, 1, "=1+2");
    model.setUserInput(0, 2, 1, "=SUM(B1,C1)");
    for (const [row, value] of [
      [1, "1"],
      [2, "2"],
      [3, "3"],
    ] as const) {
      model.setUserInput(0, row, 2, value);
    }
    model.setUserInput(0, 1, 3, "10");
    await mount(renderTestWorkbook(model, actions, state));
    const container = workbookContainer(canvasElement);
    const formulaBar = formulaBarEditor(container);
    await expect(formulaBar).toHaveValue("=1+2");
    // The formula bar starts its draft on pointerdown without drawing it. A
    // paste from the context menu has no keydown before its input.
    fireEvent.pointerDown(formulaBar);
    formulaBar.focus();
    appendNativeInput(formulaBar, "*3");
    await expect(state.getEditingText()).toBe("=1+2*3");
    await userEvent.keyboard("{Enter}");
    await expect(model.getCellContent(0, 1, 1)).toBe("=1+2*3");

    model.setSelectedSheet(0);
    model.setSelectedCell(2, 1);
    actions.current?.refresh();
    await waitFor(() => expect(formulaBar).toHaveValue("=SUM(B1,C1)"));
    // A click after B1 starts the draft there; the next redraw keeps it
    fireEvent.pointerDown(formulaBar);
    formulaBar.focus();
    formulaBar.setSelectionRange(7, 7);
    actions.current?.refresh();
    await userEvent.keyboard(":B3");
    await expect(state.getEditingText()).toBe("=SUM(B1:B3,C1)");
    await userEvent.keyboard("{Enter}");
    await expect(model.getFormattedCellValue(0, 2, 1)).toBe("16");
  },
};

export const FormulaBarPicksAtMovedCaret: Story = {
  args: { direction: "undo" },
  globals: { locale: "en-US" },
  play: async ({ mount, canvasElement }) => {
    const model = new Model("Picking from the formula bar", "en", "UTC", "en");
    const actions = createRef<WorkbookActions>();
    const state = new WorkbookState();
    model.setUserInput(0, 1, 1, "=SUM(,B1)");
    model.setUserInput(0, 1, 2, "1");
    model.setUserInput(0, 1, 4, "4");
    await mount(renderTestWorkbook(model, actions, state));
    const container = workbookContainer(canvasElement);
    const formulaBar = formulaBarEditor(container);
    fireEvent.pointerDown(formulaBar);
    formulaBar.focus();
    // A selection dragged right to left keeps its direction through a redraw
    formulaBar.setSelectionRange(5, 8, "backward");
    fireEvent.keyUp(formulaBar);
    actions.current?.refresh();
    await waitFor(() => expect(state.getEditingCell()?.cursorEnd).toBe(8));
    await expect(formulaBar.selectionDirection).toBe("backward");
    // A pick lands at the caret the user placed, not at the end
    formulaBar.setSelectionRange(5, 5);
    fireEvent.keyUp(formulaBar);
    await waitFor(() => expect(state.getEditingCell()?.cursorEnd).toBe(5));
    const { grid, atColumn } = sheetPointer(container, model);
    fireEvent.pointerDown(grid, atColumn(4));
    fireEvent.pointerUp(grid, atColumn(4));
    await waitFor(() => expect(state.getEditingText()).toBe("=SUM(D1,B1)"));
    await userEvent.keyboard("{Enter}");
    await expect(model.getCellContent(0, 1, 1)).toBe("=SUM(D1,B1)");
    await expect(model.getFormattedCellValue(0, 1, 1)).toBe("5");
  },
};

export const F4KeepsBackwardSelection: Story = {
  args: { direction: "undo" },
  globals: { locale: "en-US" },
  play: async ({ mount, canvasElement }) => {
    const model = new Model("F4 selection", "en", "UTC", "en");
    const actions = createRef<WorkbookActions>();
    const state = new WorkbookState();
    model.setUserInput(0, 1, 1, "=SUM(B1)");
    await mount(renderTestWorkbook(model, actions, state));
    const editor = formulaBarEditor(workbookContainer(canvasElement));
    fireEvent.pointerDown(editor);
    editor.focus();
    editor.setSelectionRange(1, 3, "backward");

    await userEvent.keyboard("{F4}");
    await expect(editor).toHaveValue("=SUM(B1)");
    await expect([editor.selectionStart, editor.selectionEnd]).toEqual([1, 3]);
    await expect(editor.selectionDirection).toBe("backward");

    editor.setSelectionRange(5, 7, "backward");
    await userEvent.keyboard("{F4}");
    await expect(state.getEditingText()).toBe("=SUM($B$1)");
    await expect(editor).toHaveValue("=SUM($B$1)");
    await expect([editor.selectionStart, editor.selectionEnd]).toEqual([5, 9]);
    await expect(editor.selectionDirection).toBe("backward");
  },
};

// The formula bar edits "=SUM(,B1)" with the caret at 5, before any pick
async function formulaBarAtArgument(
  mount: (workbook: ReturnType<typeof renderTestWorkbook>) => Promise<unknown>,
  canvasElement: HTMLElement,
  sheetName = "Source",
) {
  const model = new Model("Formula bar reference", "en", "UTC", "en");
  const actions = createRef<WorkbookActions>();
  const state = new WorkbookState();
  model.setUserInput(0, 1, 1, "=SUM(,B1)");
  model.setUserInput(0, 1, 2, "8");
  model.setUserInput(0, 1, 3, "3");
  model.newSheet();
  model.renameSheet(1, sheetName);
  model.setUserInput(1, 1, 2, "2");
  model.setSelectedSheet(0);
  await mount(renderTestWorkbook(model, actions, state));
  const { container, editor } = await waitFor(() => {
    const container = workbookContainer(canvasElement);
    return { container, editor: formulaBarEditor(container) };
  });
  fireEvent.pointerDown(editor);
  editor.focus();
  editor.setSelectionRange(5, 5);
  // React fires onSelect on keyup and selectionchange, not the native select
  // event: the keyup syncs the draft's cursor now
  fireEvent.keyUp(editor);
  await waitFor(() => expect(state.getEditingCell()?.cursorEnd).toBe(5));
  return { model, actions, state, container, editor };
}

async function formulaBarWithPickedReference(
  mount: (workbook: ReturnType<typeof renderTestWorkbook>) => Promise<unknown>,
  canvasElement: HTMLElement,
  sheetName = "Source",
  referenceSheet = 1,
) {
  const { model, actions, state, container, editor } =
    await formulaBarAtArgument(mount, canvasElement, sheetName);
  model.setSelectedSheet(referenceSheet);
  actions.current?.refresh();
  const { grid, atColumn } = sheetPointer(container, model);
  fireEvent.pointerDown(grid, atColumn(2));
  fireEvent.pointerUp(grid, atColumn(2));
  const reference = referenceSheet === 0 ? "B1" : `${sheetName}!B1`;
  await waitFor(() => expect(editor).toHaveValue(`=SUM(${reference},B1)`));
  return { model, actions, state, container, editor };
}

export const FormulaBarKeepsBackwardSelectionAfterPeerRename: Story = {
  args: { direction: "undo" },
  globals: { locale: "en-US" },
  play: async ({ mount, canvasElement }) => {
    const { model, actions, editor } = await formulaBarWithPickedReference(
      mount,
      canvasElement,
    );
    editor.setSelectionRange(14, 17, "backward");
    await expect(editor.selectionDirection).toBe("backward");
    editAsPeer(model, (peer) => peer.renameSheet(1, "X"));
    actions.current?.refresh();
    await waitFor(() => expect(editor).toHaveValue("=SUM(X!B1,B1)"));
    await expect([editor.selectionStart, editor.selectionEnd]).toEqual([9, 12]);
    await expect(editor.selectionDirection).toBe("backward");
  },
};

export const PartialSelectionKeepsDeletedReference: Story = {
  args: { direction: "undo" },
  globals: { locale: "en-US" },
  play: async ({ mount, canvasElement }) => {
    const { model, state, editor } = await formulaBarWithPickedReference(
      mount,
      canvasElement,
    );
    editor.setSelectionRange(5, 11);
    editAsPeer(model, (peer) => peer.deleteSheet(1));
    await expect(editor).toHaveValue("=SUM(Source!B1,B1)");
    await userEvent.keyboard("7{Enter}");
    await expect(editor).toHaveValue("=SUM(#REF!7,B1)");
    await expect(state.getEditingCell()?.missingReferenceAt).toBe(5);
    await expect(model.getCellContent(0, 1, 1)).toBe("=SUM(,B1)");
  },
};

function editBesideDeletedReference(
  insert: (editor: HTMLTextAreaElement) => void | Promise<void>,
): Story {
  return {
    args: { direction: "undo" },
    globals: { locale: "en-US" },
    play: async ({ mount, canvasElement }) => {
      const { model, state, editor } = await formulaBarWithPickedReference(
        mount,
        canvasElement,
      );
      // Select the last two characters of Source!B1 and the comma after it.
      editor.setSelectionRange(12, 15, "backward");
      editAsPeer(model, (peer) => peer.deleteSheet(1));
      await expect(editor).toHaveValue("=SUM(Source!B1,B1)");

      await insert(editor);
      await expect(editor).toHaveValue("=SUM(#REF!+B1)");
      await expect(state.getEditingText()).toBe("=SUM(#REF!+B1)");
      await expect([editor.selectionStart, editor.selectionEnd]).toEqual([
        11, 11,
      ]);
      await userEvent.keyboard("{Enter}");
      await expect(state.getEditingCell()?.missingReferenceAt).toBe(5);
      await expect(model.getCellContent(0, 1, 1)).toBe("=SUM(,B1)");
    },
  };
}

export const KeyReplacesTextBesideDeletedReference = editBesideDeletedReference(
  async () => {
    await userEvent.keyboard("+");
  },
);

export const NativeInputReplacesTextBesideDeletedReference =
  editBesideDeletedReference((editor) => replaceNativeSelection(editor, "+"));

export const NativeInputWithoutBeforeInputKeepsDeletedReference: Story = {
  args: { direction: "undo" },
  globals: { locale: "en-US" },
  play: async ({ mount, canvasElement }) => {
    const { model, state, editor } = await formulaBarWithPickedReference(
      mount,
      canvasElement,
    );
    editor.setSelectionRange(12, 15);
    editAsPeer(model, (peer) => peer.deleteSheet(1));
    await expect(editor).toHaveValue("=SUM(Source!B1,B1)");

    // Without the pre-input selection, "B2" over "B1," diffs as an edit
    // inside the reference: the placeholder comes back selected
    replaceNativeSelection(editor, "B2", { beforeInput: false });
    await expect(editor).toHaveValue("=SUM(#REF!,B1)");
    await expect(state.getEditingText()).toBe("=SUM(#REF!,B1)");
    await expect([editor.selectionStart, editor.selectionEnd]).toEqual([5, 10]);
    await expect(state.getEditingCell()?.missingReferenceAt).toBe(5);
    await expect(model.getCellContent(0, 1, 1)).toBe("=SUM(,B1)");
  },
};

function editAcrossRenamedReference(
  insert: (editor: HTMLTextAreaElement) => void | Promise<void>,
): Story {
  return {
    args: { direction: "undo" },
    globals: { locale: "en-US" },
    play: async ({ mount, canvasElement }) => {
      const { model, state, editor } = await formulaBarWithPickedReference(
        mount,
        canvasElement,
      );
      model.setUserInput(1, 1, 3, "7");
      // Select "B1,B": the address of Source!B1 and the text after it. A
      // pending key's selection keeps its place in the address of X!B1.
      editor.setSelectionRange(12, 16, "backward");
      editAsPeer(model, (peer) => peer.renameSheet(1, "X"));
      await expect(editor).toHaveValue("=SUM(Source!B1,B1)");

      await insert(editor);
      const formula = "=SUM(X!C1)";
      await expect(editor).toHaveValue(formula);
      await expect(state.getEditingText()).toBe(formula);
      await expect([editor.selectionStart, editor.selectionEnd]).toEqual([
        8, 8,
      ]);
      await userEvent.keyboard("{Enter}");
      await expect(model.getCellContent(0, 1, 1)).toBe(formula);
      await expect(model.getFormattedCellValue(0, 1, 1)).toBe("7");
    },
  };
}

export const KeyReplacesSelectionAcrossRenamedReference =
  editAcrossRenamedReference(async () => {
    await userEvent.keyboard("C");
  });

export const NativeInputReplacesSelectionAcrossRenamedReference =
  editAcrossRenamedReference((editor) => replaceNativeSelection(editor, "C"));

function editRowOfRenamedReference(
  insert: (editor: HTMLTextAreaElement) => void | Promise<void>,
  {
    start = 8,
    end = 9,
    direction = "backward",
  }: {
    start?: number;
    end?: number;
    direction?: "forward" | "backward" | "none";
  } = {},
): Story {
  return {
    args: { direction: "undo" },
    globals: { locale: "en-US" },
    play: async ({ mount, canvasElement }) => {
      const { model, state, editor } = await formulaBarWithPickedReference(
        mount,
        canvasElement,
        "S",
      );
      model.setUserInput(1, 2, 2, "20");
      editor.setSelectionRange(start, end, direction);
      editAsPeer(model, (peer) => peer.renameSheet(1, "Destination"));
      await expect(editor).toHaveValue("=SUM(S!B1,B1)");

      await insert(editor);
      const formula = "=SUM(Destination!B2,B1)";
      await expect(editor).toHaveValue(formula);
      await expect(state.getEditingText()).toBe(formula);
      await expect([editor.selectionStart, editor.selectionEnd]).toEqual([
        19, 19,
      ]);
      await userEvent.keyboard("{Enter}");
      await expect(model.getCellContent(0, 1, 1)).toBe(formula);
      await expect(model.getFormattedCellValue(0, 1, 1)).toBe("28");
    },
  };
}

export const KeyEditsRowOfRenamedReference = editRowOfRenamedReference(
  async () => {
    await userEvent.keyboard("2");
  },
);

export const NativeInputEditsRowOfRenamedReference = editRowOfRenamedReference(
  (editor) => replaceNativeSelection(editor, "2"),
);

// Backspace after "S!B1" and Delete before its "1" act on the unchanged row
export const BackspaceEditsRowOfRenamedReference = editRowOfRenamedReference(
  async () => {
    await userEvent.keyboard("{Backspace}2");
  },
  { start: 9, end: 9, direction: "none" },
);

export const DeleteEditsRowOfRenamedReference = editRowOfRenamedReference(
  async () => {
    await userEvent.keyboard("{Delete}2");
  },
  { start: 8, end: 8, direction: "none" },
);

export const NativeInputWithoutBeforeInputKeepsRenamedReference: Story = {
  args: { direction: "undo" },
  globals: { locale: "en-US" },
  play: async ({ mount, canvasElement }) => {
    const { model, actions, state, editor } =
      await formulaBarWithPickedReference(mount, canvasElement);
    editor.setSelectionRange(12, 15);
    editAsPeer(model, (peer) => peer.renameSheet(1, "X"));
    await expect(editor).toHaveValue("=SUM(Source!B1,B1)");

    replaceNativeSelection(editor, "+", { beforeInput: false });
    await expect(editor).toHaveValue("=SUM(X!B1,B1)");
    await expect([editor.selectionStart, editor.selectionEnd]).toEqual([9, 9]);
    await expect(state.getEditingCell()?.missingReferenceAt).toBeNull();

    // A second rename proves that the rejected edit kept the live anchor.
    editAsPeer(model, (peer) => peer.renameSheet(1, "Next"));
    actions.current?.refresh();
    await waitFor(() => expect(editor).toHaveValue("=SUM(Next!B1,B1)"));
    editor.setSelectionRange(12, 13);
    replaceNativeSelection(editor, "+");
    await userEvent.keyboard("{Enter}");
    await expect(model.getCellContent(0, 1, 1)).toBe("=SUM(Next!B1+B1)");
  },
};

export const ShiftedKeyKeepsRewrittenQualifier: Story = {
  args: { direction: "undo" },
  globals: { locale: "en-US" },
  play: async ({ mount, canvasElement }) => {
    const { model, state, editor } = await formulaBarWithPickedReference(
      mount,
      canvasElement,
    );
    editor.setSelectionRange(6, 8);
    editAsPeer(model, (peer) => peer.renameSheet(1, "X"));
    await expect(editor).toHaveValue("=SUM(Source!B1,B1)");

    await userEvent.keyboard("{Shift>}+{/Shift}");
    await expect(editor).toHaveValue("=SUM(X!B1,B1)");
    await expect(state.getEditingCell()?.referencedRange?.str).toBe("X!B1");
    await expect([editor.selectionStart, editor.selectionEnd]).toEqual([9, 9]);
  },
};

export const BackspaceKeepsMovedReference: Story = {
  args: { direction: "undo" },
  globals: { locale: "en-US" },
  play: async ({ mount, canvasElement }) => {
    const { model, state, editor } = await formulaBarWithPickedReference(
      mount,
      canvasElement,
    );
    editor.setSelectionRange(14, 14);
    editAsPeer(model, (peer) => peer.insertRows(1, 1, 1));
    await expect(editor).toHaveValue("=SUM(Source!B1,B1)");

    await userEvent.keyboard("{Backspace}");
    await expect(editor).toHaveValue("=SUM(Source!B2,B1)");
    await expect(state.getEditingCell()?.referencedRange?.str).toBe(
      "Source!B2",
    );
  },
};

// Stage a pick of row 1 in `column` just before React handles the next key,
// while the textarea still displays the text the user saw
function pickAtKeydown(
  editor: HTMLTextAreaElement,
  state: WorkbookState,
  sheet: number,
  column: number,
) {
  const staged: { valueAtKeydown?: string } = {};
  editor.addEventListener(
    "keydown",
    () => {
      staged.valueAtKeydown = editor.value;
      state.setEditingReference(
        {
          sheet,
          rowStart: 1,
          rowEnd: 1,
          columnStart: column,
          columnEnd: column,
        },
        1,
        column,
      );
    },
    { capture: true, once: true },
  );
  return staged;
}

// A collapsed deletion as the browser performs it natively: beforeinput
// reports the caret, not the deleted character
function deleteNativeCharacter(editor: HTMLTextAreaElement, forward: boolean) {
  const { value, selectionStart: caret } = editor;
  const input = {
    bubbles: true,
    inputType: forward ? "deleteContentForward" : "deleteContentBackward",
  };
  if (
    !editor.dispatchEvent(
      new InputEvent("beforeinput", { ...input, cancelable: true }),
    )
  ) {
    return;
  }
  const start = forward ? caret : Math.max(0, caret - 1);
  const end = forward ? Math.min(caret + 1, value.length) : caret;
  Object.getOwnPropertyDescriptor(
    HTMLTextAreaElement.prototype,
    "value",
  )?.set?.call(editor, value.slice(0, start) + value.slice(end));
  editor.setSelectionRange(start, start);
  editor.dispatchEvent(new InputEvent("input", input));
}

async function pressMacDeletion(editor: HTMLTextAreaElement, forward: boolean) {
  // user-event has no macOS text bindings. Simulate the browser's native edit
  // after the shortcut's keydown so it uses the selection left by the editor.
  const chord = { key: forward ? "d" : "h", ctrlKey: true };
  if (await fireEvent.keyDown(editor, chord)) {
    deleteNativeCharacter(editor, forward);
  }
  await fireEvent.keyUp(editor, chord);
}

// The formula bar shows the reference repaired by a peer's sheet deletion as
// "=SUM(#REF!,B1)", with the caret on the placeholder
async function formulaBarOnDeletedReference(
  mount: (workbook: ReturnType<typeof renderTestWorkbook>) => Promise<unknown>,
  canvasElement: HTMLElement,
) {
  const picked = await formulaBarWithPickedReference(mount, canvasElement);
  editAsPeer(picked.model, (peer) => peer.deleteSheet(1));
  picked.actions.current?.refresh();
  await waitFor(() => expect(picked.editor).toHaveValue("=SUM(#REF!,B1)"));
  picked.editor.setSelectionRange(7, 7);
  return picked;
}

function deleteDuringReferencePick(
  key: "Backspace" | "Delete",
  change: "repair" | "qualify" | "repair-selection",
): Story {
  return {
    args: { direction: "undo" },
    globals: { locale: "en-US" },
    play: async ({ mount, canvasElement }) => {
      const repairing = change !== "qualify";
      const { model, actions, state, editor } = repairing
        ? await formulaBarOnDeletedReference(mount, canvasElement)
        : await formulaBarWithPickedReference(
            mount,
            canvasElement,
            "Source",
            0,
          );
      const shown = repairing ? "=SUM(#REF!,B1)" : "=SUM(B1,B1)";
      if (!repairing) {
        editor.setSelectionRange(5, 5);
      } else if (change === "repair-selection") {
        editor.setSelectionRange(5, 10);
      }
      const staged = repairing
        ? pickAtKeydown(editor, state, 0, 3)
        : pickAtKeydown(editor, state, 1, 2);
      await userEvent.keyboard(`{${key}}`);
      await expect(staged.valueAtKeydown).toBe(shown);
      if (repairing) {
        // The character was on the placeholder, which the pick replaced
        await expect(editor).toHaveValue("=SUM(C1,B1)");
        await expect(state.getEditingCell()?.referencedRange?.str).toBe("C1");
        if (change === "repair-selection") {
          editAsPeer(model, (peer) => peer.insertRows(0, 1, 1));
          actions.current?.refresh();
          await waitFor(() => expect(editor).toHaveValue("=SUM(C2,B1)"));
          await expect(state.getEditingCell()?.referencedRange?.str).toBe("C2");
        }
      } else {
        // The "B" the user saw is still the first character of the address
        await expect(editor).toHaveValue("=SUM(Source!1,B1)");
        await expect([editor.selectionStart, editor.selectionEnd]).toEqual([
          12, 12,
        ]);
        await expect(state.getEditingCell()?.referencedRange).toBeNull();
      }
    },
  };
}

export const BackspaceKeepsJustRepairedReference = deleteDuringReferencePick(
  "Backspace",
  "repair",
);

export const DeleteKeepsJustRepairedReference = deleteDuringReferencePick(
  "Delete",
  "repair",
);

export const BackspaceKeepsReferenceAfterSelectedRepair =
  deleteDuringReferencePick("Backspace", "repair-selection");

export const DeleteKeepsReferenceAfterSelectedRepair =
  deleteDuringReferencePick("Delete", "repair-selection");

export const DeleteActsOnAddressAfterAddedQualifier = deleteDuringReferencePick(
  "Delete",
  "qualify",
);

export const CtrlHKeepsJustRepairedReference: Story = {
  args: { direction: "undo" },
  globals: { locale: "en-US" },
  play: async ({ mount, canvasElement }) => {
    const { state, editor } = await formulaBarOnDeletedReference(
      mount,
      canvasElement,
    );
    const staged = pickAtKeydown(editor, state, 0, 3);
    await pressMacDeletion(editor, false);
    await expect(staged.valueAtKeydown).toBe("=SUM(#REF!,B1)");
    await expect(editor).toHaveValue("=SUM(C1,B1)");
    await expect(state.getEditingCell()?.referencedRange?.str).toBe("C1");
  },
};

function macDeletionAfterAddedQualifier(forward: boolean): Story {
  return {
    args: { direction: "undo" },
    globals: { locale: "en-US" },
    play: async ({ mount, canvasElement }) => {
      const { state, editor } = await formulaBarWithPickedReference(
        mount,
        canvasElement,
        "Source",
        0,
      );
      editor.setSelectionRange(6, 6);
      const staged = pickAtKeydown(editor, state, 1, 2);
      await pressMacDeletion(editor, forward);
      await expect(staged.valueAtKeydown).toBe("=SUM(B1,B1)");
      const expected = forward ? "=SUM(Source!B,B1)" : "=SUM(Source!1,B1)";
      await expect(editor).toHaveValue(expected);
      await expect(state.getEditingText()).toBe(expected);
    },
  };
}

export const CtrlHDeletesAddressAfterAddedQualifier =
  macDeletionAfterAddedQualifier(false);

export const CtrlDDeletesAddressAfterAddedQualifier =
  macDeletionAfterAddedQualifier(true);

// A pick of B1 lands at keydown. After the shortcut and redraw, typing
// replaces the selection the shortcut left.
function selectionKeyDuringFirstPick(
  chord: Parameters<typeof fireEvent.keyDown>[1],
  native: (editor: HTMLTextAreaElement) => void | Promise<void>,
  selected: [number, number],
  expectedText: string,
  {
    keys = "7",
    direction,
  }: {
    keys?: string;
    direction?: HTMLTextAreaElement["selectionDirection"];
  } = {},
): Story {
  return {
    args: { direction: "undo" },
    globals: { locale: "en-US" },
    play: async ({ mount, canvasElement }) => {
      const { state, editor } = await formulaBarAtArgument(
        mount,
        canvasElement,
      );
      await expect(editor).toHaveValue("=SUM(,B1)");
      pickAtKeydown(editor, state, 0, 2);
      await expect(await fireEvent.keyDown(editor, chord)).toBe(true);
      await native(editor);
      await fireEvent.keyUp(editor, chord);
      await expect(editor).toHaveValue("=SUM(B1,B1)");
      await expect([editor.selectionStart, editor.selectionEnd]).toEqual(
        selected,
      );
      if (direction) {
        await expect(editor.selectionDirection).toBe(direction);
      }
      await userEvent.keyboard(keys);
      await expect(editor).toHaveValue(expectedText);
      await expect(state.getEditingText()).toBe(expectedText);
    },
  };
}

const selectAll = (editor: HTMLTextAreaElement) => editor.select();

export const CommandASelectsAllDuringFirstPick = selectionKeyDuringFirstPick(
  { key: "a", code: "KeyA", metaKey: true },
  selectAll,
  [0, 11],
  "7",
);

export const NonLatinCtrlASelectsAllDuringFirstPick =
  selectionKeyDuringFirstPick(
    { key: "ф", code: "KeyA", ctrlKey: true },
    async (editor) => {
      await expect(editor).toHaveValue("=SUM(B1,B1)");
      selectAll(editor);
    },
    [0, 11],
    "7",
  );

// user-event has no macOS text bindings: Ctrl+E moves to the end of the line
export const CtrlEMovesToLineEndDuringFirstPick = selectionKeyDuringFirstPick(
  { key: "e", code: "KeyE", ctrlKey: true },
  (editor) => editor.setSelectionRange(9, 9),
  [11, 11],
  "=SUM(B1,B1)7",
);

export const CtrlShiftBSelectsBeforeFirstPick = selectionKeyDuringFirstPick(
  { key: "B", code: "KeyB", ctrlKey: true, shiftKey: true },
  async (editor) => {
    await expect(editor).toHaveValue("=SUM(,B1)");
    // macOS extends the selection back one character.
    editor.setSelectionRange(4, 5, "backward");
  },
  [4, 5],
  "=SUM(B1,B1)",
  { keys: "(", direction: "backward" },
);

export const BackspaceDuringFirstPickDeletesShownText: Story = {
  args: { direction: "undo" },
  globals: { locale: "en-US" },
  play: async ({ mount, canvasElement }) => {
    const { state, editor } = await formulaBarAtArgument(mount, canvasElement);
    const staged = pickAtKeydown(editor, state, 0, 2);
    await userEvent.keyboard("{Backspace}");
    await expect(staged.valueAtKeydown).toBe("=SUM(,B1)");
    // The key deleted the "(" the user saw. The pick stays after it.
    await expect(editor).toHaveValue("=SUMB1,B1)");
    await expect([editor.selectionStart, editor.selectionEnd]).toEqual([4, 4]);
    await expect(state.getEditingText()).toBe("=SUMB1,B1)");
  },
};

export const EditorCommandsKeepRewrittenQualifier: Story = {
  args: { direction: "undo" },
  globals: { locale: "en-US" },
  play: async ({ mount, canvasElement }) => {
    const { model, state, editor } = await formulaBarWithPickedReference(
      mount,
      canvasElement,
    );
    editor.setSelectionRange(6, 8);
    editAsPeer(model, (peer) => peer.renameSheet(1, "X"));
    await userEvent.keyboard("{F4}");
    await expect(editor).toHaveValue("=SUM(X!B1,B1)");

    editor.setSelectionRange(5, 6);
    editAsPeer(model, (peer) => peer.renameSheet(1, "Next"));
    await userEvent.keyboard("{Alt>}{Enter}{/Alt}");
    await expect(editor).toHaveValue("=SUM(Next!B1,B1)");
    await expect(state.getEditingCell()?.referencedRange?.str).toBe("Next!B1");
  },
};

export const CompositionKeepsAddedQualifier: Story = {
  args: { direction: "undo" },
  globals: { locale: "en-US" },
  play: async ({ mount, canvasElement }) => {
    const { model, actions, state, container, editor } =
      await formulaBarWithPickedReference(mount, canvasElement, "Source", 0);
    model.setUserInput(1, 1, 3, "7");
    editor.setSelectionRange(5, 6, "backward");
    fireEvent.compositionStart(editor, { data: "" });

    model.setSelectedSheet(1);
    actions.current?.refresh();
    const { grid, atColumn } = sheetPointer(container, model);
    fireEvent.pointerDown(grid, atColumn(2));
    fireEvent.pointerUp(grid, atColumn(2));
    await expect(state.getEditingText()).toBe("=SUM(Source!B1,B1)");
    await expect(editor).toHaveValue("=SUM(B1,B1)");

    const draft = state.getEditingCell();
    if (!draft) {
      throw new Error("Expected an active draft during composition");
    }
    await expect(editor).toHaveFocus();
    // Simulate a handoff to the cell editor while the composition is active.
    draft.focus = "cell";
    editor.blur();
    await expect(editor).not.toHaveFocus();
    await expect(state.getEditingCell()).toBe(draft);

    replaceNativeSelection(editor, "C");
    fireEvent.compositionEnd(editor, { data: "C" });
    draft.focus = "formula-bar";
    editor.focus();
    const formula = "=SUM(Source!C1,B1)";
    await expect(editor).toHaveValue(formula);
    await expect([editor.selectionStart, editor.selectionEnd]).toEqual([
      13, 13,
    ]);
    await userEvent.keyboard("{End}{Enter}");
    await expect(model.getCellContent(0, 1, 1)).toBe(formula);
    await expect(model.getFormattedCellValue(0, 1, 1)).toBe("15");
  },
};

export const CompositionFollowsRepairedPlaceholder: Story = {
  args: { direction: "undo" },
  globals: { locale: "en-US" },
  play: async ({ mount, canvasElement }) => {
    const { model, actions, state, container, editor } =
      await formulaBarWithPickedReference(mount, canvasElement);
    editAsPeer(model, (peer) => peer.deleteSheet(1));
    actions.current?.refresh();
    await waitFor(() => expect(editor).toHaveValue("=SUM(#REF!,B1)"));
    editor.setSelectionRange(5, 5);
    fireEvent.compositionStart(editor, { data: "" });

    const { grid, atColumn } = sheetPointer(container, model);
    fireEvent.pointerDown(grid, atColumn(3));
    fireEvent.pointerUp(grid, atColumn(3));
    await expect(state.getEditingText()).toBe("=SUM(C1,B1)");
    await expect(editor).toHaveValue("=SUM(#REF!,B1)");

    replaceNativeSelection(editor, "-1");
    fireEvent.compositionEnd(editor, { data: "-1" });
    await expect(editor).toHaveValue("=SUM(C1-1,B1)");
    await expect([editor.selectionStart, editor.selectionEnd]).toEqual([9, 9]);
    await userEvent.keyboard("{Enter}");
    await expect(model.getCellContent(0, 1, 1)).toBe("=SUM(C1-1,B1)");
    await expect(model.getFormattedCellValue(0, 1, 1)).toBe("10");
  },
};

export const CompositionReplacesSelectionPastRepairedPlaceholder: Story = {
  args: { direction: "undo" },
  globals: { locale: "en-US" },
  play: async ({ mount, canvasElement }) => {
    const { model, actions, state, container, editor } =
      await formulaBarWithPickedReference(mount, canvasElement);
    editAsPeer(model, (peer) => peer.deleteSheet(1));
    actions.current?.refresh();
    await waitFor(() => expect(editor).toHaveValue("=SUM(#REF!,B1)"));
    // Compose over "#REF!," and pick C1 meanwhile
    editor.setSelectionRange(5, 11);
    fireEvent.compositionStart(editor, { data: "" });

    const { grid, atColumn } = sheetPointer(container, model);
    fireEvent.pointerDown(grid, atColumn(3));
    fireEvent.pointerUp(grid, atColumn(3));
    await expect(state.getEditingText()).toBe("=SUM(C1,B1)");
    await expect(editor).toHaveValue("=SUM(#REF!,B1)");

    replaceNativeSelection(editor, "4+");
    fireEvent.compositionEnd(editor, { data: "4+" });
    await expect(editor).toHaveValue("=SUM(4+B1)");
    await expect([editor.selectionStart, editor.selectionEnd]).toEqual([7, 7]);
    await userEvent.keyboard("{Enter}");
    await expect(model.getCellContent(0, 1, 1)).toBe("=SUM(4+B1)");
    await expect(model.getFormattedCellValue(0, 1, 1)).toBe("12");
  },
};

export const RepairKeepsSelectionBesideDeletedReference: Story = {
  args: { direction: "undo" },
  globals: { locale: "en-US" },
  play: async ({ mount, canvasElement }) => {
    const { model, actions, container, editor } =
      await formulaBarWithPickedReference(mount, canvasElement);
    editAsPeer(model, (peer) => peer.deleteSheet(1));
    actions.current?.refresh();
    await waitFor(() => expect(editor).toHaveValue("=SUM(#REF!,B1)"));
    editor.setSelectionRange(10, 14);
    const { grid, atColumn } = sheetPointer(container, model);
    fireEvent.pointerDown(grid, atColumn(3));
    fireEvent.pointerUp(grid, atColumn(3));
    await waitFor(() => expect(editor).toHaveValue("=SUM(C1,B1)"));
    await expect([editor.selectionStart, editor.selectionEnd]).toEqual([7, 11]);
    await userEvent.keyboard("){Enter}");
    await expect(model.getCellContent(0, 1, 1)).toBe("=SUM(C1)");
  },
};

export const PickRepairingDeletedReferenceKeepsTyping: Story = {
  args: { direction: "undo" },
  globals: { locale: "en-US" },
  play: async ({ mount, canvasElement }) => {
    const model = new Model("Repairing by pointer", "en", "UTC", "en");
    const actions = createRef<WorkbookActions>();
    const state = new WorkbookState();
    const container = await draftWithDeletedReference(
      () => mount(renderTestWorkbook(model, actions, state)),
      canvasElement,
      model,
      actions,
      state,
      "=SUM(",
    );
    model.setUserInput(0, 1, 3, "7");
    model.setSelectedSheet(0);
    actions.current?.refresh();
    const { grid, atColumn } = sheetPointer(container, model);
    fireEvent.pointerDown(grid, atColumn(3));
    fireEvent.pointerUp(grid, atColumn(3));
    await waitFor(() =>
      expect(activeCellEditor(container)).toHaveValue("=SUM(C1"),
    );
    // The caret follows the picked reference instead of selecting it
    await userEvent.keyboard("){Enter}");
    await expect(model.getCellContent(0, 1, 1)).toBe("=SUM(C1)");
    await expect(model.getFormattedCellValue(0, 1, 1)).toBe("7");
  },
};

export const ArrowRepairingDeletedReferenceKeepsTyping: Story = {
  args: { direction: "undo" },
  globals: { locale: "en-US" },
  play: async ({ mount, canvasElement }) => {
    const model = new Model("Repairing by arrow", "en", "UTC", "en");
    const actions = createRef<WorkbookActions>();
    const state = new WorkbookState();
    const container = await draftWithDeletedReference(
      () => mount(renderTestWorkbook(model, actions, state)),
      canvasElement,
      model,
      actions,
      state,
      "=SUM(",
    );
    model.setUserInput(0, 1, 2, "5");
    await userEvent.keyboard("{ArrowRight}");
    await waitFor(() =>
      expect(activeCellEditor(container)).toHaveValue("=SUM(B1"),
    );
    await userEvent.keyboard("){Enter}");
    await expect(model.getCellContent(0, 1, 1)).toBe("=SUM(B1)");
    await expect(model.getFormattedCellValue(0, 1, 1)).toBe("5");
  },
};

export const KeyBeforeRedrawKeepsDeletedReference: Story = {
  args: { direction: "undo" },
  globals: { locale: "en-US" },
  play: async ({ mount, canvasElement }) => {
    const model = new Model("A key before the redraw", "en", "UTC", "en");
    const actions = createRef<WorkbookActions>();
    const state = new WorkbookState();
    const container = await draftWithDeletedReference(
      () => mount(renderTestWorkbook(model, actions, state)),
      canvasElement,
      model,
      actions,
      state,
      "=SUM(",
      false,
    );
    // The key's own keydown finds the deletion (here Shift's, which goes
    // down first): its input lands after the placeholder, not over it
    await userEvent.keyboard("{Shift>}){/Shift}");
    await expect(activeCellEditor(container)).toHaveValue("=SUM(#REF!)");
    await expect(state.getEditingCell()?.missingReferenceAt).toBe(5);
    await userEvent.keyboard("{Enter}");
    await expect(model.getCellContent(0, 1, 1)).toBe("Saved");
    await expect(state.getEditingText()).toBe("=SUM(#REF!)");

    // A pick repairs it and the caret stays after ")"
    model.setUserInput(0, 1, 3, "7");
    model.setSelectedSheet(0);
    actions.current?.refresh();
    const { grid, atColumn } = sheetPointer(container, model);
    fireEvent.pointerDown(grid, atColumn(3));
    fireEvent.pointerUp(grid, atColumn(3));
    await waitFor(() =>
      expect(activeCellEditor(container)).toHaveValue("=SUM(C1)"),
    );
    await userEvent.keyboard("*2{Enter}");
    await expect(model.getCellContent(0, 1, 1)).toBe("=SUM(C1)*2");
  },
};

export const KeyInsideDeletedReferenceLandsAfterIt: Story = {
  args: { direction: "undo" },
  globals: { locale: "en-US" },
  play: async ({ mount, canvasElement }) => {
    const model = new Model("A key inside #REF!", "en", "UTC", "en");
    const actions = createRef<WorkbookActions>();
    const state = new WorkbookState();
    const container = await draftWithDeletedReference(
      () => mount(renderTestWorkbook(model, actions, state)),
      canvasElement,
      model,
      actions,
      state,
      "=SUM(",
      false,
    );
    // The caret was inside "Source!B1" when the sheet went away
    activeCellEditor(container).setSelectionRange(8, 8);
    await userEvent.keyboard("x");
    await expect(activeCellEditor(container)).toHaveValue("=SUM(#REF!x");
    await expect(state.getEditingCell()?.missingReferenceAt).toBe(5);
  },
};

export const EnterFindingDeletedReferenceSelectsIt: Story = {
  args: { direction: "undo" },
  globals: { locale: "en-US" },
  play: async ({ mount, canvasElement }) => {
    const model = new Model("Enter finds #REF!", "en", "UTC", "en");
    const actions = createRef<WorkbookActions>();
    const state = new WorkbookState();
    const container = await draftWithDeletedReference(
      () => mount(renderTestWorkbook(model, actions, state)),
      canvasElement,
      model,
      actions,
      state,
      "=SUM(",
      false,
    );
    // The blocked Enter leaves the placeholder selected, as a redraw would
    await userEvent.keyboard("{Enter}");
    await expect(model.getCellContent(0, 1, 1)).toBe("Saved");
    const editor = activeCellEditor(container);
    await expect(editor).toHaveValue("=SUM(#REF!");
    await expect([editor.selectionStart, editor.selectionEnd]).toEqual([5, 10]);
  },
};

export const HelperCompletesInFrontOfDeletedReference: Story = {
  args: { direction: "undo" },
  globals: { locale: "en-US" },
  play: async ({ mount, canvasElement }) => {
    const model = new Model("Completing next to #REF!", "en", "UTC", "en");
    const actions = createRef<WorkbookActions>();
    const state = new WorkbookState();
    const page = canvasElement.ownerDocument;
    const container = await draftWithDeletedReference(
      () => mount(renderTestWorkbook(model, actions, state)),
      canvasElement,
      model,
      actions,
      state,
      "=1+",
    );
    const editor = activeCellEditor(container);
    editor.setSelectionRange(3, 3);
    await userEvent.keyboard("SUMPR");
    await expect(state.getEditingText()).toBe("=1+SUMPR#REF!");
    await expect(state.getEditingCell()?.missingReferenceAt).toBe(8);
    // With the caret after the placeholder the helper still completes SUMPR
    editor.setSelectionRange(13, 13);
    fireEvent.keyUp(editor);
    await waitFor(() => expect(page.querySelector(".ic-fh")).not.toBeNull());
    await userEvent.keyboard("{Tab}");
    await expect(state.getEditingText()).toBe("=1+SUMPRODUCT(#REF!");
    await expect(state.getEditingCell()?.missingReferenceAt).toBe(14);
    await userEvent.keyboard("{Enter}");
    await expect(model.getCellContent(0, 1, 1)).toBe("Saved");
  },
};

export const PendingReferenceExtendsFromItsMovedEndpoint: Story = {
  args: { direction: "undo" },
  globals: { locale: "en-US" },
  play: async ({ mount, canvasElement }) => {
    const model = new Model("Moved reference endpoint", "en", "UTC", "en");
    const actions = createRef<WorkbookActions>();
    const state = new WorkbookState();
    model.setUserInput(0, 2, 1, "10");
    model.setUserInput(0, 3, 1, "20");
    await mount(renderTestWorkbook(model, actions, state));
    workbookContainer(canvasElement).focus();
    await userEvent.keyboard("=SUM({ArrowDown}{Shift>}{ArrowDown}{/Shift}");
    await expect(state.getEditingText()).toBe("=SUM(A2:A3");
    editAsPeer(model, (peer) => peer.moveRows(0, 3, 1, -1));
    actions.current?.refresh();
    await userEvent.keyboard("{Shift>}{ArrowDown}{/Shift}");
    await expect(state.getEditingText()).toBe("=SUM(A3");
    await userEvent.keyboard("){Enter}");
    await expect(model.getFormattedCellValue(0, 1, 1)).toBe("10");
  },
};

export const EscapeClosesHelperAndKeepsDraft: Story = {
  args: { direction: "undo" },
  globals: { locale: "en-US" },
  play: async ({ mount, canvasElement }) => {
    const model = new Model("Closing the formula helper", "en", "UTC", "en");
    const actions = createRef<WorkbookActions>();
    const state = new WorkbookState();
    const page = canvasElement.ownerDocument;
    await draftWithDeletedReference(
      () => mount(renderTestWorkbook(model, actions, state)),
      canvasElement,
      model,
      actions,
      state,
      "=SUM(",
    );
    // The helper shows the arguments of SUM: Escape closes it, not the draft
    await waitFor(() => expect(page.querySelector(".ic-fh")).not.toBeNull());
    await userEvent.keyboard("{Escape}");
    await waitFor(() => expect(page.querySelector(".ic-fh")).toBeNull());
    await expect(state.getEditingText()).toBe("=SUM(#REF!");

    await userEvent.keyboard("{Escape}");
    await expect(state.getEditingCell()).toBeNull();
    await expect(model.getCellContent(0, 1, 1)).toBe("Saved");
    workbookContainer(canvasElement).focus();
    await userEvent.keyboard("=SUM(");
    await waitFor(() => expect(page.querySelector(".ic-fh")).not.toBeNull());
  },
};

export const KeptDraftOwnsWorkbookFocus: Story = {
  args: { direction: "undo" },
  globals: { locale: "en-US" },
  play: async ({ mount, canvasElement }) => {
    const model = new Model("A kept formula draft", "en", "UTC", "en");
    const actions = createRef<WorkbookActions>();
    const state = new WorkbookState();
    const container = await draftWithDeletedReference(
      () =>
        mount(
          <>
            {renderTestWorkbook(model, actions, state)}
            <button type="button">Outside the workbook</button>
          </>,
        ),
      canvasElement,
      model,
      actions,
      state,
      "=1+",
    );
    const editor = container.querySelector<HTMLTextAreaElement>(
      ".ic-worksheet-editor-wrapper textarea",
    );
    // Leaving the workbook keeps the draft
    within(canvasElement)
      .getByRole("button", { name: "Outside the workbook" })
      .focus();
    await expect(state.getEditingText()).toBe("=1+#REF!");

    // A double-click on the grid does not start another edit over it
    const { grid, atColumn } = sheetPointer(container, model);
    fireEvent.doubleClick(grid, atColumn(3));
    await expect(state.getEditingText()).toBe("=1+#REF!");

    // Focusing the workbook, as a click on its chrome does, focuses the draft
    container.focus();
    await expect(editor).toHaveFocus();
    await expect(editor?.selectionStart).toBe(3);
    await expect(editor?.selectionEnd).toBe(8);
    await userEvent.keyboard("5{Enter}");
    await expect(state.getEditingCell()).toBeNull();
    await expect(model.getCellContent(0, 1, 1)).toBe("=1+5");
    await expect(model.getFormattedCellValue(0, 1, 1)).toBe("6");
  },
};

export const WorkbookClipboardKeepsTheDraft: Story = {
  args: { direction: "undo" },
  globals: { locale: "en-US" },
  play: async ({ mount, canvasElement }) => {
    const model = new Model("Clipboard with a draft", "en", "UTC", "en");
    const actions = createRef<WorkbookActions>();
    const state = new WorkbookState();
    const container = await draftWithDeletedReference(
      () => mount(renderTestWorkbook(model, actions, state)),
      canvasElement,
      model,
      actions,
      state,
      "=1+",
    );
    const editor = activeCellEditor(container);
    const doc = container.ownerDocument;
    const execCommand = doc.execCommand;
    const transfers: DataTransfer[] = [];
    doc.execCommand = (command) => {
      expect(command).toBe("copy");
      expect(doc.activeElement).toBe(container);
      expect(container.contains(doc.getSelection()?.anchorNode ?? null)).toBe(
        true,
      );
      transfers.push(dispatchClipboard(container, "copy"));
      return true;
    };
    try {
      actions.current?.copy();
      await expect(transfers[0]?.getData("text/plain").trim()).toBe("Saved");
      await expect(state.getCutRange()).toBeNull();
      actions.current?.cut();
      await expect(transfers[1]?.getData(workbookClipboardMimeType)).toContain(
        '"ironcalcCut":true',
      );
      await expect(state.getCutRange()).toMatchObject({
        rowStart: 1,
        columnStart: 1,
      });
      await expect(editor).toHaveFocus();
      await expect(editor.selectionStart).toBe(3);
      await expect(editor.selectionEnd).toBe(8);
      await expect(model.getCellContent(0, 1, 1)).toBe("Saved");
      await expect(state.getEditingText()).toBe("=1+#REF!");
    } finally {
      doc.execCommand = execCommand;
    }
  },
};

export const DraftResolvesAfterHistoryReplay: Story = {
  args: { direction: "undo" },
  globals: { locale: "en-US" },
  play: async ({ mount, canvasElement }) => {
    const model = new Model("History while editing", "en", "UTC", "en");
    const actions = createRef<WorkbookActions>();
    const state = new WorkbookState();
    model.setUserInput(0, 4, 1, "Saved");
    model.insertRows(0, 2, 1);
    model.setSelectedCell(5, 1);
    await mount(renderTestWorkbook(model, actions, state));
    const container = workbookContainer(canvasElement);
    container.focus();
    await userEvent.keyboard("Draft");
    actions.current?.undo();
    await expect(state.getEditingCell()?.row).toBe(4);
    actions.current?.redo();
    await expect(state.getEditingCell()?.row).toBe(5);
    await expect(activeCellEditor(container)).toHaveFocus();
    await userEvent.keyboard("{Escape}");
    model.setSelectedCell(2, 1);
    actions.current?.refresh();
    container.focus();
    await userEvent.keyboard("Discard");
    actions.current?.undo();
    await expect(state.getEditingCell()).toBeNull();
    await expect(container).toHaveFocus();
    const { row, column } = model.getSelectedView();
    await userEvent.keyboard("New{Enter}");
    await expect(model.getCellContent(0, row, column)).toBe("New");
  },
};

export const BackgroundRefreshKeepsOtherDraftFocused: Story = {
  args: { direction: "undo" },
  globals: { locale: "en-US" },
  play: async ({ mount, canvasElement }) => {
    const first = new Model("Background workbook", "en", "UTC", "en");
    const second = new Model("Foreground workbook", "en", "UTC", "en");
    const firstActions = createRef<WorkbookActions>();
    const secondActions = createRef<WorkbookActions>();
    const firstState = new WorkbookState();
    const secondState = new WorkbookState();
    await draftWithDeletedReference(
      () =>
        mount(
          <>
            {renderTestWorkbook(first, firstActions, firstState)}
            <div data-testid="foreground">
              {renderTestWorkbook(second, secondActions, secondState)}
            </div>
          </>,
        ),
      canvasElement,
      first,
      firstActions,
      firstState,
      "=1+",
    );
    const foreground = within(canvasElement).getByTestId("foreground");
    const container = workbookContainer(foreground);
    container.focus();
    await userEvent.keyboard("Still editing");
    const editor = activeCellEditor(container);
    await expect(editor).toHaveFocus();
    editAsPeer(first, (peer) => peer.deleteRows(0, 1, 1));
    firstActions.current?.refresh();
    await expect(firstState.getEditingCell()).toBeNull();
    await expect(editor).toHaveFocus();
    await expect(secondState.getEditingText()).toBe("Still editing");
    await expect(second.getCellContent(0, 1, 1)).toBe("");
  },
};

export const DiscardedWorkbookReleasesDraftAnchors: Story = {
  args: { direction: "undo" },
  globals: { locale: "en-US" },
  play: async ({ mount, canvasElement }) => {
    const first = new Model("Original workbook", "en", "UTC", "en");
    const second = new Model("Replacement workbook", "en", "UTC", "en");
    const recordAnchors = (model: Model) => {
      const ids: number[] = [];
      const create = model.createRangeAnchor.bind(model);
      model.createRangeAnchor = (...args) => {
        const id = create(...args);
        ids.push(id);
        return id;
      };
      return ids;
    };
    const firstIds = recordAnchors(first);
    const secondIds = recordAnchors(second);
    function Host() {
      const [model, setModel] = useState<Model | null>(first);
      return (
        <>
          <button type="button" onClick={() => setModel(second)}>
            Replace workbook
          </button>
          <button type="button" onClick={() => setModel(null)}>
            Unmount workbook
          </button>
          {model && (
            <div style={{ height: 480 }}>
              <IronCalc model={model} />
            </div>
          )}
        </>
      );
    }
    await mount(<Host />);
    const startDraft = async (model: Model, ids: number[]) => {
      const container = workbookContainer(canvasElement);
      container.focus();
      await userEvent.keyboard("=1+");
      const { grid, atColumn } = sheetPointer(container, model);
      fireEvent.pointerDown(grid, atColumn(2));
      fireEvent.pointerUp(grid, atColumn(2));
      await expect(ids).toHaveLength(4);
      await expect(ids.every((id) => model.getRangeAnchor(id))).toBe(true);
    };
    await startDraft(first, firstIds);
    // Dispatch the click without blurring the editor first.
    fireEvent.click(
      within(canvasElement).getByRole("button", { name: "Replace workbook" }),
    );
    await waitFor(() =>
      expect(firstIds.every((id) => !first.getRangeAnchor(id))).toBe(true),
    );
    await startDraft(second, secondIds);
    fireEvent.click(
      within(canvasElement).getByRole("button", { name: "Unmount workbook" }),
    );
    await waitFor(() =>
      expect(secondIds.every((id) => !second.getRangeAnchor(id))).toBe(true),
    );
  },
};

export const FormulaBarReturnsFocusWhenEditedSheetIsDeleted: Story = {
  args: { direction: "undo" },
  globals: { locale: "en-US" },
  play: async ({ mount, canvasElement }) => {
    const model = new Model(
      "Formula bar on a deleted sheet",
      "en",
      "UTC",
      "en",
    );
    const actions = createRef<WorkbookActions>();
    const state = new WorkbookState();
    model.newSheet();
    model.setUserInput(1, 1, 1, "Other");
    model.setSelectedSheet(1);
    await mount(renderTestWorkbook(model, actions, state));
    const container = workbookContainer(canvasElement);
    const formulaBar = container.querySelector<HTMLTextAreaElement>(
      ".ic-formula-bar-editor-wrapper textarea",
    );
    if (!formulaBar) {
      throw new Error("Expected the formula bar editor");
    }
    await userEvent.click(formulaBar);
    await expect(formulaBar).toHaveFocus();
    await expect(state.getEditingCell()).toMatchObject({
      sheet: 1,
      focus: "formula-bar",
    });

    editAsPeer(model, (peer) => peer.deleteSheet(1));
    actions.current?.refresh();
    await expect(state.getEditingCell()).toBeNull();
    await waitFor(() => expect(container).toHaveFocus());
    // The keys reach the grid again
    await userEvent.keyboard("{ArrowDown}");
    await expect(Array.from(model.getSelectedCell())).toEqual([0, 2, 1]);
  },
};

export const OlderBuildKeepsCellsReadOnly: Story = {
  args: { direction: "undo" },
  globals: { locale: "en-US" },
  play: async ({ mount, canvasElement }) => {
    const model = new Model("A build without range anchors", "en", "UTC", "en");
    const actions = createRef<WorkbookActions>();
    const state = new WorkbookState();
    model.setUserInput(0, 1, 1, "Saved");
    // Older WASM builds cannot keep a draft on its cell
    Object.defineProperty(model, "createRangeAnchor", { value: undefined });
    await mount(renderTestWorkbook(model, actions, state));
    const container = workbookContainer(canvasElement);
    container.focus();
    await userEvent.keyboard("Draft{Enter}{ArrowUp}{F2}");
    await expect(state.getEditingCell()).toBeNull();
    const { grid, atColumn } = sheetPointer(container, model);
    fireEvent.doubleClick(grid, atColumn(1));
    await expect(state.getEditingCell()).toBeNull();
    await expect(model.getCellContent(0, 1, 1)).toBe("Saved");
    await expect(
      container.querySelector(".ic-formula-bar-editor-wrapper textarea"),
    ).toBeDisabled();

    // The rest of the workbook stays editable
    fireEvent.contextMenu(grid, atColumn(1));
    const screen = within(canvasElement.ownerDocument.body);
    await expect(
      await screen.findByRole("menuitem", { name: /Cut/ }),
    ).toBeInTheDocument();
  },
};

export const DraftFollowsPeerRowInsert: Story = {
  args: { direction: "undo" },
  globals: { locale: "en-US" },
  play: async ({ mount, canvasElement }) => {
    const model = new Model("Rows inserted while editing", "en", "UTC", "en");
    const actions = createRef<WorkbookActions>();
    const state = new WorkbookState();
    model.setUserInput(0, 4, 1, "Above");
    model.setUserInput(0, 5, 1, "Edited");
    model.setSelectedCell(5, 1);
    await mount(renderTestWorkbook(model, actions, state));
    const container = workbookContainer(canvasElement);
    container.focus();
    await userEvent.keyboard("Draft");

    editAsPeer(model, (peer) => peer.insertRows(0, 2, 1));
    actions.current?.refresh();
    await expect(state.getEditingCell()).toMatchObject({ row: 6, column: 1 });
    await userEvent.keyboard("{Enter}");
    await expect(model.getCellContent(0, 6, 1)).toBe("Draft");
    await expect(model.getCellContent(0, 5, 1)).toBe("Above");

    // A draft whose row is deleted is dropped, and the grid gets the keys back
    model.setSelectedCell(6, 1);
    actions.current?.refresh();
    container.focus();
    await userEvent.keyboard("Second");
    await expect(state.getEditingCell()).toMatchObject({ row: 6 });
    editAsPeer(model, (peer) => peer.deleteRows(0, 6, 1));
    actions.current?.refresh();
    await expect(state.getEditingCell()).toBeNull();
    await waitFor(() => expect(container).toHaveFocus());
    await expect(model.getCellContent(0, 6, 1)).toBe("");
  },
};

export const CutRemainsBoundToItsSourceWorksheet: Story = {
  args: { direction: "undo" },
  globals: { locale: "en-US" },
  play: async ({ mount, canvasElement }) => {
    const model = new Model("Clipboard sheets", "en", "UTC", "en");
    const actions = createRef<WorkbookActions>();
    model.setUserInput(0, 1, 1, "Other sheet data");
    model.newSheet();
    model.setUserInput(1, 1, 1, "=1+1");
    await mount(renderTestWorkbook(model, actions));
    const container = await waitFor(() => workbookContainer(canvasElement));

    const cut = dispatchClipboard(container, "cut");
    model.moveSheet(1, 0);
    model.setSelectedCell(2, 1);
    await toolbarPaste(
      actions,
      {
        "text/plain": cut.getData("text/plain"),
        "text/html": cut.getData("text/html"),
      },
      () => {
        expect([
          model.getCellContent(0, 1, 1),
          model.getCellContent(0, 2, 1),
          model.getCellContent(1, 1, 1),
        ]).toEqual(["", "=1+1", "Other sheet data"]);
      },
    );

    const stale = dispatchClipboard(container, "cut");
    const oldSheetId = model.getWorksheetsProperties()[0].sheet_id;
    model.deleteSheet(0);
    model.newSheet();
    await expect(model.getWorksheetsProperties()[1].sheet_id).toBe(oldSheetId);
    model.setUserInput(1, 2, 1, "Replacement sheet data");
    model.setSelectedCell(3, 1);
    dispatchClipboard(container, "paste", stale);
    await expect(model.getCellContent(1, 2, 1)).toBe("Replacement sheet data");
    await expect(model.getCellContent(1, 3, 1)).toBe("2");
  },
};

export const CutExpiresAcrossPastePaths: Story = {
  args: { direction: "undo" },
  globals: { locale: "en-US" },
  play: async ({ mount, canvasElement }) => {
    const model = new Model("Clipboard lifecycle", "en", "UTC", "en");
    const actions = createRef<WorkbookActions>();
    model.setUserInput(0, 1, 1, "=1+1");
    await mount(renderTestWorkbook(model, actions));
    const container = await waitFor(() => workbookContainer(canvasElement));
    const contents = (row: number) => model.getCellContent(0, row, 1);

    const cut = dispatchClipboard(container, "cut");
    model.setSelectedCell(2, 1);
    await toolbarPaste(
      actions,
      {
        "text/plain": cut.getData("text/plain"),
        "text/html": cut.getData("text/html"),
      },
      () => expect([contents(1), contents(2)]).toEqual(["", "=1+1"]),
    );

    model.setUserInput(0, 1, 1, "New source value");
    for (const target of [3, 4]) {
      model.setSelectedCell(target, 1);
      dispatchClipboard(container, "paste", cut);
      await expect([contents(1), contents(target)]).toEqual([
        "New source value",
        "2",
      ]);
    }

    model.setSelectedCell(2, 1);
    const cancelled = dispatchClipboard(container, "cut");
    container.focus();
    await userEvent.keyboard("{Escape}");
    model.setSelectedCell(5, 1);
    dispatchClipboard(container, "paste", cancelled);
    await expect([contents(2), contents(5)]).toEqual(["=1+1", "2"]);

    model.setSelectedCell(2, 1);
    const edited = dispatchClipboard(container, "cut");
    model.setUserInput(0, 2, 1, "Peer edit");
    model.setSelectedCell(6, 1);
    dispatchClipboard(container, "paste", edited);
    await expect([contents(2), contents(6)]).toEqual(["Peer edit", "2"]);
  },
};

// A rich-text editor can keep the marker of a cut's HTML table while its user
// edits the table: pasting it back pastes the edited text and moves nothing.
export const EditedHtmlTableDoesNotMoveACut: Story = {
  args: { direction: "undo" },
  globals: { locale: "en-US" },
  play: async ({ mount, canvasElement }) => {
    const model = new Model("Edited clipboard table", "en", "UTC", "en");
    const actions = createRef<WorkbookActions>();
    model.setUserInput(0, 1, 1, "=1+1");
    await mount(renderTestWorkbook(model, actions));
    const container = await waitFor(() => workbookContainer(canvasElement));
    const contents = (row: number) => model.getCellContent(0, row, 1);

    const cut = dispatchClipboard(container, "cut");
    const edited = new DataTransfer();
    edited.setData("text/plain", "Edited elsewhere");
    edited.setData("text/html", cut.getData("text/html"));
    model.setSelectedCell(2, 1);
    dispatchClipboard(container, "paste", edited);
    await expect([contents(1), contents(2)]).toEqual([
      "=1+1",
      "Edited elsewhere",
    ]);

    model.setSelectedCell(1, 1);
    const toolbarCut = dispatchClipboard(container, "cut");
    model.setSelectedCell(3, 1);
    await toolbarPaste(
      actions,
      {
        "text/plain": "Edited again",
        "text/html": toolbarCut.getData("text/html"),
      },
      () => {
        expect([contents(1), contents(3)]).toEqual(["=1+1", "Edited again"]);
      },
    );
  },
};

export const AddedBlankClipboardColumnDoesNotMoveACut: Story = {
  args: { direction: "undo" },
  globals: { locale: "en-US" },
  play: async ({ mount, canvasElement }) => {
    const model = new Model("Edited cut dimensions", "en", "UTC", "en");
    const actions = createRef<WorkbookActions>();
    model.setUserInput(0, 1, 1, "=1+1");
    model.setUserInput(0, 2, 2, "Native paste clears this cell");
    model.setUserInput(0, 3, 2, "Toolbar paste clears this cell");
    await mount(renderTestWorkbook(model, actions));
    const container = workbookContainer(canvasElement);
    const editedCut = () => {
      model.setSelectedCell(1, 1);
      const cut = dispatchClipboard(container, "cut");
      return {
        "text/plain": `${cut.getData("text/plain")}\t`,
        "text/html": cut
          .getData("text/html")
          .replace("</tr>", "<td></td></tr>"),
      };
    };
    const verify = (row: number) => {
      expect(model.getCellContent(0, 1, 1)).toBe("=1+1");
      expect(model.getCellContent(0, row, 1)).toBe("2");
      expect(model.getCellContent(0, row, 2)).toBe("");
    };
    const native = new DataTransfer();
    for (const [type, value] of Object.entries(editedCut())) {
      native.setData(type, value);
    }
    model.setSelectedCell(2, 1);
    dispatchClipboard(container, "paste", native);
    verify(2);

    const toolbar = editedCut();
    model.setSelectedCell(3, 1);
    await toolbarPaste(actions, toolbar, () => verify(3));
  },
};

export const ToolbarPastesStyledBlankRange: Story = {
  args: { direction: "undo" },
  globals: { locale: "en-US" },
  play: async ({ mount, canvasElement }) => {
    const model = new Model("Styled blank cells", "en", "UTC", "en");
    const actions = createRef<WorkbookActions>();
    model.updateRangeStyle(
      { sheet: 0, row: 1, column: 1, width: 2, height: 1 },
      "font.b",
      "true",
    );
    model.setUserInput(0, 3, 1, "First");
    model.setUserInput(0, 3, 2, "Second");
    model.setSelectedCell(1, 1);
    model.setSelectedRange(1, 1, 1, 2);
    await mount(renderTestWorkbook(model, actions));
    const container = workbookContainer(canvasElement);
    const copy = dispatchClipboard(container, "copy");
    await expect(copy.getData("text/plain")).toBe("");
    model.setSelectedCell(3, 1);
    await toolbarPaste(
      actions,
      { "text/html": copy.getData("text/html") },
      () => {
        for (const column of [1, 2]) {
          expect(model.getCellContent(0, 3, column)).toBe("");
          expect(model.getCellStyle(0, 3, column).style.font.b).toBe(true);
        }
      },
    );
    model.undo();
    await expect(model.getCellContent(0, 3, 1)).toBe("First");
    await expect(model.getCellContent(0, 3, 2)).toBe("Second");
    for (const column of [1, 2]) {
      await expect(model.getCellStyle(0, 3, column).style.font.b).toBe(false);
    }
  },
};

export const RejectedCutCanBeRetried: Story = {
  args: { direction: "undo" },
  globals: { locale: "en-US" },
  play: async ({ mount, canvasElement }) => {
    const model = new Model("Clipboard retry", "en", "UTC", "en");
    const actions = createRef<WorkbookActions>();
    const merged = { sheet: 0, row: 2, column: 2, width: 3, height: 1 };
    model.setUserInput(0, 1, 1, "=1+1");
    model.setUserInput(0, 1, 2, "Second source cell");
    model.setSelectedRange(1, 1, 1, 2);
    model.mergeCells(merged);
    await mount(renderTestWorkbook(model, actions));
    const container = await waitFor(() => workbookContainer(canvasElement));
    const screen = within(canvasElement.ownerDocument.body);

    const cut = dispatchClipboard(container, "cut");
    model.setSelectedCell(2, 2);
    dispatchClipboard(container, "paste", cut);
    const error = await screen.findByRole("dialog", { name: "Cannot paste" });
    await expect(model.getCellContent(0, 1, 1)).toBe("=1+1");
    await expect(model.getCellContent(0, 1, 2)).toBe("Second source cell");
    await userEvent.click(within(error).getByRole("button", { name: "OK" }));

    model.unmergeCells(merged);
    dispatchClipboard(container, "paste", cut);
    await expect(model.getCellContent(0, 1, 1)).toBe("");
    await expect(model.getCellContent(0, 2, 2)).toBe("=1+1");
    await expect(model.getCellContent(0, 2, 3)).toBe("Second source cell");
  },
};

// What another IronCalc instance writes: its copy pastes with formulas, its
// cut pastes as values and never moves (or clears) anything.
export const AnotherInstanceCopyKeepsFormulas: Story = {
  args: { direction: "undo" },
  globals: { locale: "en-US" },
  play: async ({ mount, canvasElement }) => {
    const source = new Model("Other workbook", "en", "UTC", "en");
    const merged = { sheet: 0, row: 1, column: 1, width: 2, height: 1 };
    source.setUserInput(0, 1, 1, "=1+1");
    source.mergeCells(merged);
    source.updateRangeStyle(merged, "font.b", "true");
    const model = new Model("Clipboard target", "en", "UTC", "en");
    const actions = createRef<WorkbookActions>();
    await mount(renderTestWorkbook(model, actions));
    const container = await waitFor(() => workbookContainer(canvasElement));

    const copy = new DataTransfer();
    writeWorkbookClipboard(copy, source, false);
    model.setSelectedCell(2, 1);
    dispatchClipboard(container, "paste", copy);
    await expect(model.getCellContent(0, 2, 1)).toBe("=1+1");
    await expect(model.getCellStyle(0, 2, 1).style.font.b).toBe(true);
    await expect(model.getMergedCells(0)).toEqual([
      { row: 2, column: 1, width: 2, height: 1 },
    ]);
    model.undo();
    await expect(model.getCellContent(0, 2, 1)).toBe("");
    await expect(model.getMergedCells(0)).toEqual([]);
    await expect(model.canUndo()).toBe(false);
    model.redo();

    const cut = new DataTransfer();
    writeWorkbookClipboard(cut, source, true);
    model.setSelectedCell(3, 1);
    dispatchClipboard(container, "paste", cut);
    await expect(model.getCellContent(0, 3, 1)).toBe("2");
    await expect(source.getCellContent(0, 1, 1)).toBe("=1+1");
  },
};

export const PortablePasteDistinguishesSourceAndDestinationErrors: Story = {
  args: { direction: "undo" },
  globals: { locale: "en-US" },
  play: async ({ mount, canvasElement }) => {
    const source = new Model("Other workbook", "en", "UTC", "en");
    source.setUserInput(0, 1, 1, "=1+1");
    source.mergeCells({ sheet: 0, row: 1, column: 1, width: 2, height: 1 });
    const copy = new DataTransfer();
    writeWorkbookClipboard(copy, source, false);

    const model = new Model("Clipboard target", "en", "UTC", "en");
    const actions = createRef<WorkbookActions>();
    await mount(renderTestWorkbook(model, actions));
    const container = await waitFor(() => workbookContainer(canvasElement));
    const screen = within(canvasElement.ownerDocument.body);
    const badCopy = new DataTransfer();
    const payload = JSON.parse(copy.getData(workbookClipboardMimeType));
    payload.copy.merges[0].width = 1;
    badCopy.setData(workbookClipboardMimeType, JSON.stringify(payload));
    badCopy.setData("text/plain", copy.getData("text/plain"));

    dispatchClipboard(container, "paste", badCopy);
    await expect(model.getCellContent(0, 1, 1)).toBe("2");
    await expect(model.getMergedCells(0)).toEqual([]);
    await expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    model.undo();
    await expect(model.getCellContent(0, 1, 1)).toBe("");
    await expect(model.canUndo()).toBe(false);

    model.setSelectedCell(1, 16384);
    const before = model.toBytes();
    dispatchClipboard(container, "paste", copy);
    await expect(
      await screen.findByRole("dialog", { name: "Cannot paste" }),
    ).toBeVisible();
    await expect(model.toBytes()).toEqual(before);
    await expect(model.canUndo()).toBe(false);
  },
};

export const SheetTabClickKeepsKeyboardOnGrid: Story = {
  args: { direction: "undo" },
  globals: { locale: "en-US" },
  play: async ({ mount, canvas }) => {
    const model = new Model("Sheet tab focus", "en", "UTC", "en");
    const actions = createRef<WorkbookActions>();
    model.newSheet();
    model.setSelectedSheet(0);
    await mount(renderTestWorkbook(model, actions));
    await userEvent.click(await canvas.findByRole("tab", { name: /^Sheet2/ }));
    await userEvent.keyboard("{ArrowDown}");
    await expect(model.getSelectedView()).toMatchObject({
      sheet: 1,
      row: 2,
      column: 1,
    });
  },
};

export const SheetDeleteConfirmClosesWhenIdIsReused: Story = {
  args: { direction: "undo" },
  globals: { locale: "en-US" },
  play: async ({ mount, canvasElement, canvas }) => {
    const model = new Model("Worksheet replacement", "en", "UTC", "en");
    const actions = createRef<WorkbookActions>();
    model.newSheet();
    await mount(renderTestWorkbook(model, actions));
    const screen = within(canvasElement.ownerDocument.body);
    const sheet2 = await canvas.findByRole("tab", { name: /^Sheet2/ });
    await userEvent.click(
      within(sheet2).getByRole("button", { name: "Open sheet menu" }),
    );
    await userEvent.click(
      await screen.findByRole("menuitem", { name: "Delete" }),
    );
    const dialog = await screen.findByRole("dialog", { name: "Are you sure?" });

    const original = model.getWorksheetsProperties()[1];
    model.deleteSheet(1);
    model.newSheet();
    model.setUserInput(1, 1, 1, "Replacement data");
    actions.current?.refresh();
    await waitFor(() => expect(dialog).not.toBeInTheDocument());
    await expect(model.getWorksheetsProperties()[1].sheet_id).toBe(
      original.sheet_id,
    );
    await expect(model.getCellContent(1, 1, 1)).toBe("Replacement data");
  },
};

export const ForeignJsonPasteFallsBackToText: Story = {
  args: { direction: "undo", hostControls: true },
  globals: { locale: "en-US" },
  play: async ({ canvas, canvasElement }) => {
    const screen = within(canvasElement.ownerDocument.body);
    const paste = await canvas.findByRole("button", {
      name: "Paste from host",
    });
    const readCells = canvas.getByRole("button", {
      name: "Read selected cells",
    });
    const readback = canvas.getByLabelText("Selected cell values");

    await withClipboard(
      async () =>
        clipboardItems({
          "application/json":
            '{"type":"copy","sheet":0,"area":[1,1,1,1],"sheetData":{"1":{"1":{}}}}',
          "text/plain": "From another app",
        }),
      async () => {
        await userEvent.click(paste);
        await afterClipboardCompletion();
        await userEvent.click(readCells);
        await expect(readSelectedContents(readback)[0]).toBe(
          "From another app",
        );
        await expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
      },
    );
  },
};
