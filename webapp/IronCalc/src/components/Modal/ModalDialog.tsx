import type { KeyboardEventHandler, ReactNode, RefObject } from "react";
import { useEffect, useRef, useState } from "react";
import { createAnchoredPortal } from "../createAnchoredPortal";
import { registerOpenModal } from "./modalEscape";
import { useExclusiveModal } from "./useExclusiveModal";

interface ModalDialogProperties {
  modalRef: RefObject<HTMLDivElement | null>;
  titleId: string;
  /** The element whose text describes the dialog, read with its name. */
  descriptionId?: string;
  onClose: () => void;
  /**
   * Closes the dialog without moving the focus, when a newer dialog opens in
   * the same widget.
   */
  onDismiss: () => void;
  onKeyDown: KeyboardEventHandler<HTMLDivElement>;
  className?: string;
  children: ReactNode;
}

export function ModalDialog({
  modalRef,
  titleId,
  descriptionId,
  onClose,
  onDismiss,
  onKeyDown,
  className,
  children,
}: ModalDialogProperties) {
  const [portalAnchor, setPortalAnchor] = useState<HTMLSpanElement | null>(
    null,
  );
  // Escape closes the modal wherever the focus is (modalEscape.ts)
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;
  useEffect(() => registerOpenModal({ close: () => onCloseRef.current() }), []);
  useExclusiveModal(portalAnchor?.closest(".ic-root"), onDismiss);

  return (
    <>
      <span ref={setPortalAnchor} hidden />
      {createAnchoredPortal(
        <div
          className="ic-modal-dialog-backdrop"
          onClick={onClose}
          // HACK: prevents the workbook from stealing focus while the modal is open
          onPointerDown={(event) => event.stopPropagation()}
          role="none"
        >
          <div
            ref={modalRef}
            className={["ic-modal-dialog", className].filter(Boolean).join(" ")}
            onClick={(event) => event.stopPropagation()}
            onKeyDown={onKeyDown}
            role="dialog"
            aria-modal="true"
            aria-labelledby={titleId}
            aria-describedby={descriptionId}
            tabIndex={-1}
          >
            {children}
          </div>
        </div>,
        portalAnchor,
      )}
    </>
  );
}
