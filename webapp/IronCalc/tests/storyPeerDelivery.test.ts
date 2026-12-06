import { afterEach, expect, test, vi } from "vitest";
import { createPeerDelivery } from "../src/components/Workbook/storyPeerDelivery";

afterEach(() => vi.useRealTimers());

test("retries the same rejected packet before delivering later packets", () => {
  vi.useFakeTimers();
  const packet = new Uint8Array([1, 2]);
  const later = new Uint8Array([3]);
  const conflict = new Error("Clear the conflicting edit before retrying");
  conflict.name = "IronCalcReplayConflict";
  const apply = vi
    .fn<(packet: Uint8Array) => void>()
    .mockImplementationOnce(() => {
      throw conflict;
    });
  const onDelivered = vi.fn();
  const onFailure = vi.fn();
  const delivery = createPeerDelivery({
    apply,
    delay: () => 100,
    onRefresh: vi.fn(),
    onDelivered,
    onFailure,
  });

  delivery.enqueue(packet);
  vi.advanceTimersByTime(100);
  expect(onDelivered).not.toHaveBeenCalled();
  expect(onFailure).toHaveBeenLastCalledWith({
    retryable: true,
    message: conflict.message,
  });
  delivery.enqueue(later);
  vi.advanceTimersByTime(1_000);
  expect(apply).toHaveBeenCalledTimes(1);

  delivery.retry();
  expect(apply.mock.calls[1][0]).toBe(packet);
  expect(onFailure).toHaveBeenLastCalledWith(null);
  expect(apply.mock.calls[2][0]).toBe(later);
  expect(onDelivered).toHaveBeenCalledTimes(2);
});

test("a resync-required failure stops retries and queued delivery", () => {
  vi.useFakeTimers();
  const error = new Error("Resync before retrying");
  error.name = "IronCalcReplayResyncRequired";
  const apply = vi.fn(() => {
    throw error;
  });
  const onFailure = vi.fn();
  const onDelivered = vi.fn();
  const onRefresh = vi.fn();
  const delay = vi.fn(() => 0);
  const delivery = createPeerDelivery({
    apply,
    delay,
    onRefresh,
    onDelivered,
    onFailure,
  });
  delivery.enqueue(new Uint8Array([1]));
  delivery.enqueue(new Uint8Array([2]));
  delivery.retry();
  vi.runAllTimers();
  expect(apply).toHaveBeenCalledTimes(1);
  expect(delay).toHaveBeenCalledTimes(1);
  expect(delivery.canEnqueue()).toBe(false);
  expect(onRefresh).toHaveBeenCalledTimes(1);
  expect(onDelivered).not.toHaveBeenCalled();
  expect(onFailure).toHaveBeenLastCalledWith({
    retryable: false,
    message: error.message,
  });
});

test("disposing delivery cancels its pending timer", () => {
  vi.useFakeTimers();
  const apply = vi.fn();
  const delivery = createPeerDelivery({
    apply,
    delay: () => 100,
    onDelivered: vi.fn(),
    onFailure: vi.fn(),
    onRefresh: vi.fn(),
  });
  delivery.enqueue(new Uint8Array([1]));
  delivery.dispose();
  vi.runAllTimers();
  expect(apply).not.toHaveBeenCalled();
});
