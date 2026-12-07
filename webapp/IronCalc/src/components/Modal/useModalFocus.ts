import { useEffect, useRef } from "react";

/**
 * Moves focus into the modal when it's open, and restores it to the previously
 * focused when closing it. Without this, closing the modal would leave
 * the user with no focused element which is unconvenient for keyboard-only users.
 * That holds whether the modal closes through `restoreFocus` or because its
 * parent stopped rendering it open.
 */
export function useModalFocus(open: boolean) {
  const modalRef = useRef<HTMLDivElement>(null);
  const previousFocusRef = useRef<HTMLElement | null>(null);

  useEffect(() => {
    if (!open) {
      return;
    }

    previousFocusRef.current = document.activeElement as HTMLElement | null;

    requestAnimationFrame(() => {
      if (!modalRef.current?.contains(document.activeElement)) {
        modalRef.current?.focus();
      }
    });

    return () => {
      // A parent can close the modal without `restoreFocus`, for instance when
      // the host replays history while the skip prompt is open. The focused
      // button goes away with the modal and the focus falls to <body>: put it
      // back. Focus that is somewhere else already stays there.
      const active = document.activeElement;
      if (!active || active === document.body) {
        previousFocusRef.current?.focus();
      }
    };
  }, [open]);

  function restoreFocus(): void {
    previousFocusRef.current?.focus();
  }

  return { modalRef, restoreFocus };
}
