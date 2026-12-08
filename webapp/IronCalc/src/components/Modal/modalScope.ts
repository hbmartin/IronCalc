import { createContext } from "react";

type ModalRequest = {
  id: number;
  dismiss: (id: number) => void;
  focusTarget: HTMLElement | null;
};

export type ModalRequestOptions = {
  /**
   * Keep the focus target of the dialog this one replaces, when the focus is
   * still inside that dialog.
   */
  keepPreviousFocus?: boolean;
  /**
   * The element that gets the focus back when the dialog closes, instead of
   * the one focused at the time of the request.
   */
  focusTarget?: HTMLElement | null;
};

export function createModalScope(getWorkbook: () => HTMLElement | null) {
  let active: ModalRequest | null = null;
  let nextId = 0;

  const focusTargetFor = (
    previous: ModalRequest | null,
    { keepPreviousFocus = false, focusTarget }: ModalRequestOptions,
  ): HTMLElement | null => {
    if (focusTarget !== undefined) {
      return focusTarget;
    }
    const focused = getWorkbook()?.ownerDocument.activeElement;
    const target = focused instanceof HTMLElement ? focused : null;
    if (
      previous &&
      keepPreviousFocus &&
      target?.closest('[aria-modal="true"]')
    ) {
      return previous.focusTarget;
    }
    return target;
  };

  return {
    getWorkbook,
    getFocusTarget: () => active?.focusTarget ?? null,
    request(
      dismiss: ModalRequest["dismiss"],
      options: ModalRequestOptions = {},
    ): number {
      const previous = active;
      const id = ++nextId;
      const focusTarget = focusTargetFor(previous, options);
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

export type ModalScope = ReturnType<typeof createModalScope>;
export const ModalScopeContext = createContext<ModalScope | null>(null);
