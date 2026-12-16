import { useLayoutEffect, useRef, type ComponentPropsWithoutRef } from "react";

interface Props extends Omit<ComponentPropsWithoutRef<"dialog">, "onClose" | "title"> {
  onDismiss: () => void;
}

export function Modal({ children, className = "", onDismiss, ...props }: Props) {
  const dialog = useRef<HTMLDialogElement>(null);
  useLayoutEffect(() => {
    const element = dialog.current!;
    if (!element.open) element.showModal();
    return () => element.close();
  }, []);
  return (
    <dialog
      {...props}
      ref={dialog}
      className={`panel modal-panel ${className}`}
      onCancel={(event) => { event.preventDefault(); onDismiss(); }}
      onClick={(event) => { if (event.target === event.currentTarget) onDismiss(); }}
    >
      {children}
    </dialog>
  );
}
