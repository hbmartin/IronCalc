import { useContext, useLayoutEffect, useRef } from "react";
import { type ModalScope, ModalScopeContext } from "./modalScope";

type Surface = "modal" | "popover";
type OpenModal = {
  scope: ModalScope | null;
  surface: Surface;
  dismiss: () => void;
};

// The open modal dialogs of each portal root (`.ic-root`), with the workbook
// scope they belong to, if any.
const openModals = new WeakMap<Element, Set<OpenModal>>();

/**
 * Coordinates dialogs in a portal root. Pass `null` while closed.
 *
 * A dialog outside any workbook, such as a host application's `Confirm`,
 * dismisses every other dialog in its root. A workbook dialog dismisses only
 * those outside any workbook: its workbook's modal scope already orders its
 * own dialogs by open request, and workbooks sharing a root keep theirs.
 * A nonmodal popover yields to a host dialog, including one already open.
 *
 * `onDismiss` must close the dialog without moving the focus: the newer
 * dialog takes it, and a dialog that closes with the focus inside it puts the
 * focus back itself (see `useModalFocus`).
 */
export function useExclusiveModal(
  root: Element | null | undefined,
  onDismiss: () => void,
  surface: Surface = "modal",
) {
  const scope = useContext(ModalScopeContext);
  const dismissRef = useRef(onDismiss);
  useLayoutEffect(() => {
    dismissRef.current = onDismiss;
  });

  useLayoutEffect(() => {
    if (!root) {
      return;
    }
    let modals = openModals.get(root);
    if (!modals) {
      modals = new Set();
      openModals.set(root, modals);
    }
    if (surface === "popover") {
      if (
        [...modals].some((other) => !other.scope && other.surface === "modal")
      ) {
        dismissRef.current();
        return;
      }
    } else {
      for (const other of [...modals]) {
        if (!scope || !other.scope) {
          other.dismiss();
        }
      }
    }
    const modal = { scope, surface, dismiss: () => dismissRef.current() };
    modals.add(modal);
    return () => {
      modals.delete(modal);
    };
  }, [root, scope, surface]);
}
