export interface PeerDeliveryFailure {
  retryable: boolean;
  message: string;
}

/** Delivery for one direction of the Synced Workbooks story. */
export function createPeerDelivery({
  apply,
  delay,
  onDelivered,
  onFailure,
}: {
  apply: (packet: Uint8Array) => void;
  delay: () => number;
  onDelivered: () => void;
  onFailure: (failure: PeerDeliveryFailure | null) => void;
}) {
  const queue: { packet: Uint8Array; readyAt: number }[] = [];
  let timer: ReturnType<typeof setTimeout> | undefined;
  let failure: PeerDeliveryFailure | null = null;

  function deliverHead(): boolean {
    const head = queue[0];
    if (!head) {
      return false;
    }
    try {
      apply(head.packet);
    } catch (error) {
      failure = {
        retryable:
          error instanceof Error && error.name === "IronCalcReplayConflict",
        message: error instanceof Error ? error.message : String(error),
      };
      onFailure(failure);
      return false;
    }
    queue.shift();
    if (failure) {
      failure = null;
      onFailure(null);
    }
    onDelivered();
    return true;
  }

  function pump() {
    while (queue[0] && !failure && timer === undefined) {
      const wait = queue[0].readyAt - Date.now();
      if (wait > 0) {
        timer = setTimeout(() => {
          timer = undefined;
          if (deliverHead()) {
            pump();
          }
        }, wait);
      } else if (!deliverHead()) {
        break;
      }
    }
  }

  return {
    enqueue(packet: Uint8Array) {
      queue.push({ packet, readyAt: Date.now() + delay() });
      pump();
    },
    retry() {
      if (failure?.retryable && deliverHead()) {
        pump();
      }
    },
    dispose() {
      clearTimeout(timer);
      timer = undefined;
      queue.length = 0;
    },
  };
}
