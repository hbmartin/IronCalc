import "./modal-dialog.css";
import { X } from "lucide-react";
import { type ReactNode, useId, useRef } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "../Button/Button";
import { IconButton } from "../Button/IconButton";
import { ModalDialog } from "./ModalDialog";
import { useModalFocus } from "./useModalFocus";
import { useModalKeyDown } from "./useModalKeyDown";

export interface ConfirmProperties {
  open: boolean;
  /** Remounts the dialog while preserving its original focus target. */
  dialogKey?: number;
  onClose: () => void;
  onConfirm: () => void;
  title: string;
  message: ReactNode;
  confirmLabel?: string;
  cancelLabel?: string;
  closeLabel?: string;
  variant?: "default" | "destructive";
  focusCancel?: boolean;
}

export function Confirm({
  open,
  dialogKey,
  onClose,
  onConfirm,
  title,
  message,
  confirmLabel = "OK",
  cancelLabel = "Cancel",
  closeLabel,
  variant = "default",
  focusCancel = false,
}: ConfirmProperties) {
  const { t } = useTranslation();
  const modalId = useId();
  const titleId = `${modalId}-title`;
  const descriptionId = `${modalId}-description`;
  const { modalRef, restoreFocus } = useModalFocus(open);
  const closeButtonRef = useRef<HTMLButtonElement>(null);
  const cancelButtonRef = useRef<HTMLButtonElement>(null);
  const confirmButtonRef = useRef<HTMLButtonElement>(null);

  const closeModal = (): void => {
    onClose();
    restoreFocus();
  };

  const handleConfirm = (): void => {
    onConfirm();
    closeModal();
  };

  const { onKeyDown } = useModalKeyDown({
    focusableElements: [closeButtonRef, cancelButtonRef, confirmButtonRef],
    onConfirm: focusCancel ? undefined : handleConfirm,
  });

  if (!open) {
    return null;
  }

  return (
    <ModalDialog
      key={dialogKey}
      modalRef={modalRef}
      titleId={titleId}
      descriptionId={descriptionId}
      onClose={closeModal}
      onDismiss={onClose}
      onKeyDown={onKeyDown}
    >
      <div className="ic-modal-dialog-header">
        <h2 id={titleId}>{title}</h2>
        <IconButton
          ref={closeButtonRef}
          icon={<X />}
          aria-label={closeLabel ?? t("common.close")}
          onClick={closeModal}
        />
      </div>
      <div id={descriptionId} className="ic-modal-dialog-body">
        {typeof message === "string" ? <p>{message}</p> : message}
      </div>
      <div className="ic-modal-dialog-footer">
        <Button
          ref={cancelButtonRef}
          size="md"
          variant="secondary"
          onClick={closeModal}
          autoFocus={focusCancel}
        >
          {cancelLabel}
        </Button>
        <Button
          ref={confirmButtonRef}
          size="md"
          autoFocus={!focusCancel}
          variant={variant === "destructive" ? "destructive" : undefined}
          onClick={handleConfirm}
        >
          {confirmLabel}
        </Button>
      </div>
    </ModalDialog>
  );
}

Confirm.displayName = "Confirm";
