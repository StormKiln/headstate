import { useEffect, useReducer, useSyncExternalStore } from "react";
import type { Query, QueryClient } from "@tanstack/react-query";
import type { PusherReceipt } from "@/types/pr";
import { retireAdvisoryDispatch } from "./advisoryDispatch";

export interface Evidence<T> { value: T; expiresAt: number; observedAt: number }
export interface DisplayEvidence<T> { value: T; freshness: "fresh" | "retained"; observedAt: number }
// Capacity, not elapsed browsing time, bounds retained display memory.
export const advisoryGcTime = Infinity;
const isAdvisory = (key: readonly unknown[]) => key[0] === "ready-stack" || key[0] === "ready-pushers" || key[0] === "review-gates";

// Publication history belongs to the actual query lifetime, never a parallel
// string-identity cache. Reset/removal retires it with query-owned display data.
// Session control separately fences login round trips with a new generation.
type Family = "stack" | "pusher" | "rules";
const publications = new WeakMap<Query, Set<Family>>();
function recordPublication(query: Query) {
  if (query.queryKey[0] !== "ready-stack" && query.queryKey[0] !== "ready-pushers") return;
  const data = query.state.data as {
    stack?: { kind: string }; lastKnown?: Evidence<unknown>; expiresAt?: number;
    row?: { last_pusher: { state: string }; rules: { state: string } };
    pusher?: Evidence<unknown>; rules?: Evidence<unknown>;
  } | undefined;
  if (!data) return;
  const now = performance.now();
  const served = publications.get(query) ?? new Set<Family>();
  if (query.queryKey[0] === "ready-stack" && data.stack && data.stack.kind !== "unknown"
    && data.lastKnown && data.lastKnown.expiresAt > now && (data.expiresAt ?? 0) > now) served.add("stack");
  if (query.queryKey[0] === "ready-pushers") {
    if (data.row?.last_pusher.state === "known" && data.pusher && data.pusher.expiresAt > now) served.add("pusher");
    if (data.row?.rules.state === "read" && data.rules && data.rules.expiresAt > now) served.add("rules");
  }
  publications.set(query, served);
}
/** Initial debt ends only after usable publication; later expiry is display-only
 * for offscreen rows, whose current authority remains independently qualified. */
export function hasUsablePublication(qc: QueryClient, key: readonly unknown[], family: Family) {
  const query = qc.getQueryCache().get(qc.defaultQueryOptions({ queryKey: key }).queryHash);
  return !!query && publications.get(query)?.has(family) === true;
}
const sessions = new WeakMap<QueryClient, ReturnType<typeof createSession>>();
function createSession(qc: QueryClient) {
  let generation = 0;
  let owner = qc.getQueryData(["viewer"]);
  const listeners = new Set<() => void>();
  // A consumer can mount after valid data was cached. Bootstrap only authority
  // that is still usable now, never infer past usability from retained history.
  for (const query of qc.getQueryCache().getAll()) recordPublication(query);
  qc.getQueryCache().subscribe(event => {
    if (event.type === "removed" || (event.type === "updated" && event.action.type === "setState")) publications.delete(event.query);
    if (event.type === "updated" && event.action.type === "success") recordPublication(event.query);
    if (event.query.queryKey[0] === "viewer" && (event.type === "removed" || event.type === "updated")) {
      const next = event.type === "removed" ? undefined : event.query.state.data;
      const reset = event.type === "updated" && event.action.type === "setState";
      if (next !== owner || reset || event.type === "removed") {
        owner = next;
        generation++;
        retireAdvisoryDispatch(qc);
        qc.removeQueries({ predicate: query => isAdvisory(query.queryKey) });
        for (const listener of listeners) listener();
      }
    }
    if (event.type === "added" && isAdvisory(event.query.queryKey)) {
      // The window bounds active observers. Evict oldest inactive identities
      // incrementally, never clear an entire useful population on one new row.
      const peers = qc.getQueryCache().findAll({ queryKey: [event.query.queryKey[0]] });
      const victims = peers.filter(query => query !== event.query && query.getObserversCount() === 0)
        .sort((a, b) => a.state.dataUpdatedAt - b.state.dataUpdatedAt);
      for (let i = 512; i < peers.length; i++) {
        const victim = victims.shift() ?? peers.filter(query => query !== event.query).sort((a, b) => a.state.dataUpdatedAt - b.state.dataUpdatedAt)[0];
        if (victim) qc.getQueryCache().remove(victim);
      }
    }
  });
  return { current: () => generation, subscribe: (listener: () => void) => { listeners.add(listener); return () => { listeners.delete(listener); }; } };
}
export function useAdvisorySession(qc: QueryClient) {
  let session = sessions.get(qc);
  if (!session) { session = createSession(qc); sessions.set(qc, session); }
  const generation = useSyncExternalStore(session.subscribe, session.current);
  return { generation, current: session.current };
}
export function receipt<T>(value: T, validFor: number | undefined, maximum: number, started: number): Evidence<T> | undefined {
  if (typeof validFor !== "number" || !Number.isFinite(validFor) || validFor < 0 || validFor > maximum) return undefined;
  return { value, expiresAt: started + validFor, observedAt: Date.now() - (performance.now() - started) - (maximum - validFor) };
}
/** A pusher's evidence from whichever lifetime its desktop sends (#2128).
 * `pusher_receipt` states its own age: deriving it from a lifetime assumed
 * here would misreport a desktop that uses a different one. Older desktops
 * send only the 60 s form. Five minutes caps what any desktop can claim. */
export function pusherReceipt<T>(value: T, reply: { pusher_receipt?: PusherReceipt; pusher_valid_for_ms?: number }, started: number): Evidence<T> | undefined {
  const sent = reply.pusher_receipt;
  if (!sent) return receipt(value, reply.pusher_valid_for_ms, 60_000, started);
  const seen = retainedReceipt({ value, age_ms: sent.age_ms }, started);
  if (!seen || !Number.isFinite(sent.valid_for_ms) || sent.valid_for_ms < 0) return undefined;
  return { ...seen, expiresAt: started + Math.min(sent.valid_for_ms, 300_000) };
}
export function display<T>(value: Evidence<T> | undefined, confirmed = true): DisplayEvidence<T> | undefined {
  return value && { value: value.value, observedAt: value.observedAt, freshness: confirmed && value.expiresAt > performance.now() ? "fresh" : "retained" };
}
export function assertCurrent(signal: AbortSignal, generation: number, current: () => number) {
  if (signal.aborted || generation !== current()) throw new DOMException("Cancelled", "AbortError");
}
/** Expiry updates display and action eligibility, without issuing requests. */
export function useEvidenceExpiry(expiries: () => number[], enabled: boolean) {
  const [revision, expire] = useReducer(value => value + 1, 0);
  useEffect(() => {
    if (!enabled) return;
    const now = performance.now();
    const next = Math.min(...expiries().filter(at => at >= now));
    if (!Number.isFinite(next)) return;
    const timer = setTimeout(expire, Math.max(0, next - now) + 1);
    return () => clearTimeout(timer);
  }, [expiries, enabled, revision]);
}

/** Native history is display-only, including a success retained after failure. */
export function retainedReceipt<T>(known: { value: T; age_ms: number } | undefined, started: number): Evidence<T> | undefined {
  if (!known || !Number.isFinite(known.age_ms) || known.age_ms < 0) return undefined;
  return { value: known.value, expiresAt: started, observedAt: Date.now() - (performance.now() - started) - known.age_ms };
}
