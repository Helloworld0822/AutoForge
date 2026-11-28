import { useCallback, useEffect, useRef, useState } from 'react';

interface SnapshotSource<T> {
  readonly load: (signal: AbortSignal) => Promise<T>;
  readonly subscribe: (update: (data: T) => void, disconnect: () => void) => () => void;
}

interface Snapshot<T> {
  readonly source: SnapshotSource<T>;
  readonly data: T | null;
  readonly error: string | null;
}

const INITIAL_SNAPSHOT_TIMEOUT_MS = 2000;

export function useLiveSnapshot<T>(source: SnapshotSource<T> | null, loadError: string) {
  const [snapshot, setSnapshot] = useState<Snapshot<T> | null>(null);
  const active = useRef<SnapshotSource<T> | null>(null);
  const pending = useRef<AbortController | null>(null);

  const refresh = useCallback(async () => {
    if (!source || active.current !== source) return;
    pending.current?.abort();
    const request = new AbortController();
    pending.current = request;
    try {
      const data = await source.load(request.signal);
      if (!request.signal.aborted) setSnapshot({ source, data, error: null });
    } catch (e) {
      if (request.signal.aborted) return;
      const error = e instanceof Error ? e.message : loadError;
      setSnapshot((prev) => ({ source, data: prev?.source === source ? prev.data : null, error }));
    } finally {
      if (pending.current === request) pending.current = null;
    }
  }, [source, loadError]);

  useEffect(() => {
    if (!source) return;
    active.current = source;
    let fallbackStarted = false;
    const fallback = () => {
      if (fallbackStarted) return;
      fallbackStarted = true;
      void refresh();
    };
    const deadline = window.setTimeout(fallback, INITIAL_SNAPSHOT_TIMEOUT_MS);
    const unsubscribe = source.subscribe((data) => {
      window.clearTimeout(deadline);
      fallbackStarted = false;
      pending.current?.abort();
      setSnapshot({ source, data, error: null });
    }, fallback);
    return () => {
      active.current = null;
      window.clearTimeout(deadline);
      unsubscribe();
      pending.current?.abort();
    };
  }, [source, refresh]);

  const current = snapshot?.source === source ? snapshot : null;
  return { data: current?.data ?? null, error: current?.error ?? null, loading: !current && !!source, refresh };
}
