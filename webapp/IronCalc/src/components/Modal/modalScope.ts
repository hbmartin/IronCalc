import { createContext } from "react";

type ModalRequest = {
  id: number;
  dismiss: (id: number) => void;
  focusTarget: HTMLElement | null;
};

export function createModalScope(getWorkbook: () => HTMLElement | null) {
  let active: ModalRequest | null = null;
  let nextId = 0;

  return {
    getWorkbook,
    getFocusTarget: () => active?.focusTarget ?? null,
    request(
      dismiss: ModalRequest["dismiss"],
      keepPreviousFocus: boolean,
    ): number {
      const previous = active;
      const id = ++nextId;
      const focused = getWorkbook()?.ownerDocument.activeElement;
      let focusTarget = focused instanceof HTMLElement ? focused : null;
      if (
        previous &&
        keepPreviousFocus &&
        focusTarget?.closest('[aria-modal="true"]')
      ) {
        focusTarget = previous.focusTarget;
      }
      // Replace the request before dismissing the old one. Its close can only
      // release its own request, even when React batches the two updates.
      active = { id, dismiss, focusTarget };
      previous?.dismiss(previous.id);
      return id;
    },
    release(id: number) {
      if (active?.id === id) {
        active = null;
      }
    },
    dismissActive() {
      const previous = active;
      active = null;
      previous?.dismiss(previous.id);
    },
    isActive: (id: number) => active?.id === id,
    hasActive: () => active !== null,
  };
}

type ModalScope = ReturnType<typeof createModalScope>;
export const ModalScopeContext = createContext<ModalScope | null>(null);
