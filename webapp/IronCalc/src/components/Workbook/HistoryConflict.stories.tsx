import type { Meta, StoryObj } from "@storybook/react";
import { useRef, useState } from "react";
import {
  expect,
  fireEvent,
  fn,
  userEvent,
  waitFor,
  within,
} from "storybook/test";
import { init, Model } from "../../index";
import { Confirm } from "../Modal";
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
              model.setSelectedSheet(0);
              actions.current?.refresh();
            }}
          >
            Select first sheet from host
          </button>
          <button
            type="button"
            onClick={() => {
              // Copies as its value, "2", in plain text.
              model.setUserInput(0, 20, 1, "=1+1");
              model.setSelectedCell(20, 1);
              actions.current?.refresh();
            }}
          >
            Add a formula from host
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

    // So does a change of workbook.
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
    await userEvent.click(
      await canvas.findByRole("button", { name: "Add sheet" }),
    );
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
      canvas.getByRole("button", { name: "Select first sheet from host" }),
    );
    await userEvent.click(
      within(confirm).getByRole("button", { name: "Yes, delete sheet" }),
    );
    await waitFor(() =>
      expect(
        canvas.queryByRole("tab", { name: /^Sheet2/ }),
      ).not.toBeInTheDocument(),
    );
    await expect(canvas.getByRole("tab", { name: /^Sheet1/ })).toBeVisible();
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

// Serves `read` as the system clipboard while `run` goes.
async function withClipboard(
  read: () => Promise<ClipboardItem[]>,
  run: () => Promise<void>,
) {
  const clipboardProperty = Object.getOwnPropertyDescriptor(
    navigator,
    "clipboard",
  );
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: { read, readText: async () => "" },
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

// Copies or cuts the workbook's selection and returns the plain text it
// wrote to the clipboard.
function copyFromWorkbook(kind: "copy" | "cut", canvasElement: HTMLElement) {
  const container = canvasElement.querySelector(".ic-workbook-container");
  if (!container) {
    throw new Error("Expected a workbook");
  }
  const written = new Map<string, string>();
  fireEvent[kind](container, {
    clipboardData: {
      setData: (type: string, value: string) => written.set(type, value),
    },
  });
  return written.get("text/plain") ?? "";
}

function readSelectedContents(readback: HTMLElement): string[] {
  const cells: { content: string }[] = JSON.parse(readback.textContent ?? "");
  return cells.map((cell) => cell.content);
}

export const ToolbarPasteUsesOnlyItsOwnClipboard: Story = {
  args: { direction: "undo", hostControls: true },
  globals: { locale: "en-US" },
  play: async ({ canvas, canvasElement }) => {
    const screen = within(canvasElement.ownerDocument.body);
    const addFormula = await canvas.findByRole("button", {
      name: "Add a formula from host",
    });
    const paste = canvas.getByRole("button", { name: "Paste from host" });
    const switchWorkbook = canvas.getByRole("button", {
      name: "Switch workbook",
    });
    const readCells = canvas.getByRole("button", {
      name: "Read selected cells",
    });
    const readback = canvas.getByLabelText("Selected cell values");
    let clipboardText = "";
    const pasteText = async (text: string) => {
      clipboardText = text;
      await userEvent.click(paste);
      await afterClipboardCompletion();
      await userEvent.click(readCells);
      return readSelectedContents(readback);
    };

    await withClipboard(
      async () => clipboardItems({ "text/plain": clipboardText }),
      async () => {
        // Text copied in another application after a cut in the workbook.
        await userEvent.click(addFormula);
        copyFromWorkbook("cut", canvasElement);
        await expect((await pasteText("hello"))[0]).toBe("hello");

        // While the clipboard holds the workbook's own copy, its cells are
        // pasted: the formula, not the "2" of the plain text.
        await userEvent.click(addFormula);
        const copied = copyFromWorkbook("copy", canvasElement);
        await expect(copied).toBe("2");
        await expect((await pasteText(copied))[0]).toBe("=1+1");

        // Another workbook gets the plain text.
        await userEvent.click(switchWorkbook);
        await expect((await pasteText(copied))[1]).toBe("2");
        await userEvent.click(switchWorkbook);
        await expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
      },
    );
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
          "application/json": '{"foo":1}',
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
