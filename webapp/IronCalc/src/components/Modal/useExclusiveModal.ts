import { useLayoutEffect, useRef } from "react";

// The open modal dialogs of each widget, keyed by its `.ic-root`
const openModals = new WeakMap<Element, Set<() => void>>();

/**
 * Keeps one modal dialog open per widget: a dialog that opens in `root`
 * dismisses the others open there, so two `aria-modal` dialogs never overlap.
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
    for (const dismissOther of [...modals]) {
      dismissOther();
    }
    const dismiss = () => dismissRef.current();
    modals.add(dismiss);
    return () => {
      modals.delete(dismiss);
    };
  }, [root]);
}
