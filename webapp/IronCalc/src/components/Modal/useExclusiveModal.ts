import { useContext, useLayoutEffect, useRef } from "react";
import { ModalScopeContext } from "./modalScope";

// Standalone dialogs still coordinate within their portal root. Workbooks
// claim their own dialogs at the time of the open request.
const openModals = new WeakMap<Element, Set<() => void>>();

/**
 * Keeps standalone dialogs exclusive within their portal root. Workbook
 * dialogs use their instance's modal scope to coordinate open requests.
 * Pass `null` while the dialog is closed.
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
    if (scope || !root) {
      return;
    }
    let modals = openModals.get(root);
    if (!modals) {
      modals = new Set();
      openModals.set(root, modals);
    }
    for (const dismissOther of [...modals]) {
      dismissOther();
    }
    const dismiss = () => dismissRef.current();
    modals.add(dismiss);
    return () => {
      modals.delete(dismiss);
    };
  }, [root, scope]);
}
