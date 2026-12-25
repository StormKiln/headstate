import { useCallback, useEffect, useRef, useState } from "react";
import * as api from "./diskInventory";
import { IS_MOBILE_BUILD } from "@/lib/target";
import { PROTECTED_CONSENT_VERSION } from "@/components/homeScanConsent";
import type { HomeCapabilities, HomeRead, HomeScan, HomeStatus } from "../types/disk";

const message = (error: unknown) => (error instanceof Error ? error.message : String(error));

/// A scan with nothing in it says nothing about the disk, so it must not
/// replace one that does.
export function hasRows(scan: HomeScan | null): boolean {
  return (
    scan !== null &&
    (scan.categories.length > 0 ||
      scan.other_folders.rows.length > 0 ||
      scan.large_files.rows.length > 0 ||
      scan.managed.length > 0 ||
      scan.measured !== "0")
  );
}

/// The home scan's state. It reads on mount and never starts a scan: a scan
/// runs only when `start` is called.
///
/// `read` is `undefined` until the saved result has been read (a skeleton),
/// and a failed read is `readError` -- two states that must not render alike,
/// and neither is "no scan yet".
const STALL_MS = 5000;
const POLL_MS = 1000;
/// After a failed read. The run goes on without us, so the reading must too.
const RETRY_MS = 5000;

export function useDiskHomeScan() {
  const [capabilities, setCapabilities] = useState<HomeCapabilities | null>(null);
  const [capabilitiesError, setCapabilitiesError] = useState<string | null>(null);
  const [read, setRead] = useState<HomeRead | undefined>(undefined);
  const [readError, setReadError] = useState<string | null>(null);
  const [status, setStatus] = useState<HomeStatus | null>(null);
  // What failed, kept apart: a status read that fails is not a start that failed.
  const [statusError, setStatusError] = useState<string | null>(null);
  const [startError, setStartError] = useState<string | null>(null);
  const [cancelError, setCancelError] = useState<string | null>(null);
  const [consentError, setConsentError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  // True once the entry count has not moved for STALL_MS: a walk blocked on a
  // macOS permission prompt looks exactly like this.
  const [stalled, setStalled] = useState(false);
  // The newest scan that had something in it, kept while a new one starts.
  const [previous, setPrevious] = useState<HomeScan | null>(null);
  const live = useRef(true);

  // A promise chain, not an `await`: the state is set in a callback, which
  // keeps the first load out of the effect body.
  const reloadResult = useCallback(
    () =>
      api.homeResult().then(
        (next) => {
          if (!live.current) return;
          setRead(next);
          setReadError(null);
          const shown = next.scan ?? next.interrupted;
          if (hasRows(shown)) setPrevious(shown);
        },
        (error: unknown) => {
          if (live.current) setReadError(message(error));
        },
      ),
    [],
  );

  useEffect(() => {
    live.current = true;
    if (!IS_MOBILE_BUILD) {
      api.homeCapabilities().then(
        (c) => live.current && setCapabilities(c),
        (e: unknown) => live.current && setCapabilitiesError(message(e)),
      );
    }
    void reloadResult();
    api.homeStatus().then(
      (s) => live.current && setStatus(s),
      (e: unknown) => live.current && setStatusError(message(e)),
    );
    return () => {
      live.current = false;
    };
  }, [reloadResult]);

  const running = status?.running === true;
  useEffect(() => {
    if (!running) return;
    let alive = true;
    let tick = 0;
    let lastVisited = -1;
    let lastMoved = Date.now();
    let timer: ReturnType<typeof setTimeout> | undefined;
    async function poll() {
      try {
        const next = await api.homeStatus();
        if (!alive) return;
        setStatus(next);
        setStatusError(null);
        // Only a walk that holds its permit can be stuck on a prompt: a scan
        // queued behind other scans is waiting for them, not for macOS.
        if (next.visited !== lastVisited || next.phase !== "walking") {
          lastVisited = next.visited;
          lastMoved = Date.now();
          setStalled(false);
        } else if (Date.now() - lastMoved >= STALL_MS) {
          setStalled(true);
        }
        tick += 1;
        // The result is heavier than the status: refresh it every few
        // seconds, and once more when the run ends.
        if (!next.running || tick % 5 === 0) await reloadResult();
        if (alive && next.running) timer = setTimeout(() => void poll(), POLL_MS);
      } catch (error) {
        if (!alive) return;
        setStatusError(message(error));
        timer = setTimeout(() => void poll(), RETRY_MS);
      }
    }
    timer = setTimeout(() => void poll(), POLL_MS);
    return () => {
      alive = false;
      setStalled(false);
      if (timer) clearTimeout(timer);
    };
  }, [running, reloadResult]);

  const perform = useCallback(async (action: () => Promise<void>, fail: (message: string | null) => void) => {
    setBusy(true);
    fail(null);
    try {
      await action();
    } catch (error) {
      fail(message(error));
    } finally {
      setBusy(false);
    }
  }, []);

  return {
    capabilities,
    capabilitiesError,
    read,
    readError,
    status,
    statusError,
    startError,
    cancelError,
    consentError,
    stalled: running && stalled,
    busy,
    previous,
    /// `fresh` discards a paused walk; without it a held walk is resumed.
    start: (fresh = false) => {
      // A cancel that failed belongs to the run it was for.
      setCancelError(null);
      return perform(async () => {
        const next = await api.startHomeScan(fresh);
        setStatus(next);
        await reloadResult();
      }, setStartError);
    },
    cancel: () =>
      perform(async () => {
        if (status?.run_id) await api.cancelHomeScan(status.run_id);
      }, setCancelError),
    /// Include the protected folders on the next scan. Consent is the version
    /// of the sentence the reader is shown; 0 withdraws it.
    setProtected: async (include: boolean) => {
      setConsentError(null);
      const protected_consent = include ? PROTECTED_CONSENT_VERSION : 0;
      try {
        await api.saveHomeSettings({ protected_consent });
        setCapabilities((c) => (c ? { ...c, settings: { protected_consent } } : c));
      } catch (error) {
        setConsentError(message(error));
      }
    },
  };
}
