import type { Meta, StoryObj } from "@storybook/react";
import { useRef, useState } from "react";
import { expect, fireEvent, userEvent, waitFor, within } from "storybook/test";
import { init, Model } from "../../index";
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
}: {
  direction: Direction;
  scenario?: Scenario;
  secondReplay?: "model" | "workbook";
  legacyModel?: boolean;
  failingReplay?: boolean;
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
      <div className="ic-widget" style={{ height: 480 }}>
        <Workbook
          ref={actions}
          model={model}
          workbookState={workbookState}
          canEdit={canEdit}
        />
      </div>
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
  args: { direction: "undo", scenario: "paste-undo", legacyModel: true },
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

    // The number format picker keeps its own state, yet opening it closes the
    // conflict prompt: the widget shows one modal dialog at a time.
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
