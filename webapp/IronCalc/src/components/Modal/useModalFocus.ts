import { useCallback, useContext, useEffect, useRef } from "react";
import { ModalScopeContext } from "./modalScope";

/**
 * Moves focus into the modal when it's open, and restores it to the previously
 * focused when closing it. Without this, closing the modal would leave
 * the user with no focused element which is unconvenient for keyboard-only users.
 * That holds whether the modal closes through `restoreFocus` or because its
 * parent stopped rendering it open.
 */
export function useModalFocus(open: boolean) {
  const scope = useContext(ModalScopeContext);
  const modalRef = useRef<HTMLDivElement>(null);
  const previousFocusRef = useRef<HTMLElement | null>(null);
  const restoreFocus = useCallback(() => {
    if (scope?.hasActive()) {
      return;
    }
    const previous = previousFocusRef.current;
    if (previous?.isConnected && previous !== document.body) {
      previous.focus();
    } else {
      scope?.getWorkbook()?.focus({ preventScroll: true });
    }
  }, [scope]);

  useEffect(() => {
    if (!open) {
      return;
    }

    // A workbook dialog gets the focus target of its open request. A dialog
    // with no request takes the focused element, as outside a workbook.
    previousFocusRef.current =
      scope?.getFocusTarget() ?? (document.activeElement as HTMLElement | null);

    const frame = requestAnimationFrame(() => {
      if (!modalRef.current?.contains(document.activeElement)) {
        modalRef.current?.focus();
      }
    });

    return () => {
      cancelAnimationFrame(frame);
      // A parent can close the modal without `restoreFocus`, for instance when
      // the host replays history while the skip prompt is open. The focused
      // button goes away with the modal and the focus falls to <body>: put it
      // back. Focus that is somewhere else already stays there.
      const active = document.activeElement;
      if (!active || active === document.body) {
        restoreFocus();
      }
    };
  }, [open, restoreFocus, scope]);

  return { modalRef, restoreFocus };
}
