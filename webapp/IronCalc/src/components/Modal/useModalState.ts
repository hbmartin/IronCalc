import {
  useCallback,
  useContext,
  useLayoutEffect,
  useRef,
  useState,
} from "react";
import { type ModalRequestOptions, ModalScopeContext } from "./modalScope";

type OpenModal<T> = { id: number; value: T };

export function useModalState<T>(onDismiss?: () => void) {
  const scope = useContext(ModalScopeContext);
  const dismissRef = useRef(onDismiss);
  const [entry, setEntry] = useState<OpenModal<T> | null>(null);
  const current = useRef<OpenModal<T> | null>(null);
  const standaloneId = useRef(0);

  useLayoutEffect(() => {
    dismissRef.current = onDismiss;
  }, [onDismiss]);

  const getCurrent = useCallback(() => current.current, []);
  const close = useCallback(
    (id: number | undefined) => {
      if (id !== undefined && current.current?.id === id) {
        current.current = null;
        scope?.release(id);
        setEntry(null);
      }
    },
    [scope],
  );
  // Returns the id of the open request, or `undefined` when a newer request
  // replaced it before it could open.
  const open = useCallback(
    (value: T, options?: ModalRequestOptions): number | undefined => {
      const id = scope
        ? scope.request((previousId) => {
            if (current.current?.id === previousId) {
              close(previousId);
              dismissRef.current?.();
            }
          }, options)
        : ++standaloneId.current;
      if (scope && !scope.isActive(id)) {
        return undefined;
      }
      const request = { id, value };
      // Imperative operations can open and close dialogs within one render.
      current.current = request;
      setEntry(request);
      return id;
    },
    [close, scope],
  );

  useLayoutEffect(
    () => () => {
      if (current.current) {
        scope?.release(current.current.id);
      }
    },
    [scope],
  );

  return { entry, open, close, getCurrent };
}
