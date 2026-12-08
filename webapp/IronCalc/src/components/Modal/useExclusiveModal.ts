import { useContext, useLayoutEffect, useRef } from "react";
import { type ModalScope, ModalScopeContext } from "./modalScope";

type OpenModal = { scope: ModalScope | null; dismiss: () => void };

// The open modal dialogs of each portal root (`.ic-root`), with the workbook
// scope they belong to, if any.
const openModals = new WeakMap<Element, Set<OpenModal>>();

/**
 * Keeps one modal dialog open per portal root, so two `aria-modal` dialogs
 * never overlap. Pass `null` while the dialog is closed.
 *
 * A dialog outside any workbook, such as a host application's `Confirm`,
 * dismisses every other dialog in its root. A workbook dialog dismisses only
 * those outside any workbook: its workbook's modal scope already orders its
 * own dialogs by open request, and workbooks sharing a root keep theirs.
 *
 * `onDismiss` must close the dialog without moving the focus: the newer
 * dialog takes it, and a dialog that closes with the focus inside it puts the
 * focus back itself (see `useModalFocus`).
 */
export function useExclusiveModal(
  root: Element | null | undefined,
  onDismiss: () => void,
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
    for (const other of [...modals]) {
      if (!scope || !other.scope) {
        other.dismiss();
      }
    }
    const modal = { scope, dismiss: () => dismissRef.current() };
    modals.add(modal);
    return () => {
      modals.delete(modal);
    };
  }, [root, scope]);
}
