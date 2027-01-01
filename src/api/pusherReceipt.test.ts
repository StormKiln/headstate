import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { pusherReceipt } from "./advisoryEvidence";

beforeEach(() => { vi.useFakeTimers(); });
afterEach(() => { vi.useRealTimers(); });

it("never trusts a pusher longer than five minutes, whatever the desktop claims", () => {
  const started = performance.now();
  expect(pusherReceipt("me", { pusher_receipt: { age_ms: 0, valid_for_ms: 9_000_000 } }, started)?.expiresAt).toBe(started + 300_000);
});

it.each([[-1, 1_000], [Number.NaN, 1_000], [0, -1], [0, Number.NaN]])("refuses an unusable receipt (age %s, valid for %s)", (age_ms, valid_for_ms) => {
  expect(pusherReceipt("me", { pusher_receipt: { age_ms, valid_for_ms }, pusher_valid_for_ms: 60_000 }, performance.now())).toBeUndefined();
});

it("counts time in transit against both the age and the lifetime", () => {
  const started = performance.now();
  vi.advanceTimersByTime(2_000);
  expect(pusherReceipt("me", { pusher_receipt: { age_ms: 10_000, valid_for_ms: 290_000 } }, started))
    .toEqual({ value: "me", expiresAt: started + 290_000, observedAt: Date.now() - 12_000 });
});
