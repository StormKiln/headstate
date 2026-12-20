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
export function useDiskHomeScan() {
  const [capabilities, setCapabilities] = useState<HomeCapabilities | null>(null);
  const [capabilitiesError, setCapabilitiesError] = useState<string | null>(null);
  const [read, setRead] = useState<HomeRead | undefined>(undefined);
  const [readError, setReadError] = useState<string | null>(null);
  const [status, setStatus] = useState<HomeStatus | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const [consentError, setConsentError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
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
      (e: unknown) => live.current && setActionError(message(e)),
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
    let timer: ReturnType<typeof setTimeout> | undefined;
    async function poll() {
      try {
        const next = await api.homeStatus();
        if (!alive) return;
        setStatus(next);
        tick += 1;
        // The result is heavier than the status: refresh it every few
        // seconds, and once more when the run ends.
        if (!next.running || tick % 5 === 0) await reloadResult();
        if (alive && next.running) timer = setTimeout(() => void poll(), 1000);
      } catch (error) {
        if (alive) setActionError(message(error));
      }
    }
    timer = setTimeout(() => void poll(), 1000);
    return () => {
      alive = false;
      if (timer) clearTimeout(timer);
    };
  }, [running, reloadResult]);

  const perform = useCallback(async (action: () => Promise<void>) => {
    setBusy(true);
    setActionError(null);
    try {
      await action();
    } catch (error) {
      setActionError(message(error));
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
    actionError,
    consentError,
    busy,
    previous,
    start: () =>
      perform(async () => {
        const next = await api.startHomeScan();
        setStatus(next);
        await reloadResult();
      }),
    cancel: () =>
      perform(async () => {
        if (status?.run_id) await api.cancelHomeScan(status.run_id);
      }),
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
