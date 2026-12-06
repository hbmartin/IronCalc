import type { Meta, StoryObj } from "@storybook/react";
import { useRef, useState } from "react";
import { expect, fireEvent, userEvent, waitFor, within } from "storybook/test";
import { init, Model } from "../../index";
import { WorkbookState } from "../workbookState";
import Workbook from "./Workbook";
import type { WorkbookActions } from "./workbookActions";

type Direction = "undo" | "redo";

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

function HistoryConflictHarness({ direction }: { direction: Direction }) {
  const [original] = useState(() => blockedAutofill(direction));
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
      <button type="button" onClick={() => actions.current?.[direction]()}>
        Replay from host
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
    const replay = canvas.getByRole("button", { name: "Replay from host" });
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
      canvas.getByRole("button", { name: "Replay from host" }),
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
