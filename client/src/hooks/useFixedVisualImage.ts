import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import { manaSymbolSourceUrl, type ManaSymbolShard } from "../services/scryfall.ts";
import { manaSymbolCandidate } from "../services/visualPacks/candidateKeys.ts";
import { visualPackRepository } from "../services/visualPacks/repository.ts";
import type {
  CandidateKey,
  CardImageSource,
} from "../services/visualPacks/types.ts";
import { useEffectiveOffline } from "../stores/connectivityStore.ts";
import { nextImageSourceIndex } from "./imageSourceLadder.ts";

/** Sources a fixed visual already resolved to, by request. A surface mounting later (a card in flight)
 *  shows the same image at once instead of a placeholder while it resolves again. */
const resolvedSources = new Map<string, CardImageSource[]>();

export interface UseFixedVisualImageResult {
  src: string | null;
  isLoading: boolean;
  source: CardImageSource | null;
  advanceFailedSource(failedSrc: string): void;
}

/** Resolve one fixed visual without synthesizing responsive companion rungs. */
export function useFixedVisualImage(
  candidate: CandidateKey | null,
  remoteSrc: string | null,
): UseFixedVisualImageResult {
  const effectiveOffline = useEffectiveOffline();
  const [repositoryRevision, setRepositoryRevision] = useState(
    visualPackRepository.currentRevision(),
  );
  const requestKey = useMemo(
    () => JSON.stringify([candidate, remoteSrc, effectiveOffline, repositoryRevision]),
    [candidate, remoteSrc, effectiveOffline, repositoryRevision],
  );
  const known = candidate ? resolvedSources.get(requestKey) : undefined;
  const [stateRequestKey, setStateRequestKey] = useState<string | null>(known ? requestKey : null);
  const [sources, setSources] = useState<CardImageSource[]>(known ?? []);
  const [sourceIndex, setSourceIndex] = useState(0);
  const [isLoading, setIsLoading] = useState(candidate !== null && !known);
  const failedSources = useRef<{ generation: string; values: Set<string> }>({
    generation: "",
    values: new Set(),
  });

  useEffect(() => visualPackRepository.subscribe(() => {
    setRepositoryRevision(visualPackRepository.currentRevision());
  }), []);

  useEffect(() => {
    let cancelled = false;
    failedSources.current = { generation: requestKey, values: new Set() };
    setStateRequestKey(requestKey);
    setSources(resolvedSources.get(requestKey) ?? []);
    setSourceIndex(0);

    if (!candidate) {
      setIsLoading(false);
      return () => {
        cancelled = true;
      };
    }

    setIsLoading(!resolvedSources.has(requestKey));
    void visualPackRepository.resolve({
      groups: [{ requested: [candidate] }],
      rung: "normal",
      allowRemote: !effectiveOffline,
      remote: remoteSrc ? { src: remoteSrc } : null,
    }).then((result) => {
      if (result.sources.length > 0) resolvedSources.set(requestKey, result.sources);
      if (cancelled) return;
      setSources(result.sources);
      // A cached source can fail while the lookup is pending: start at the first one that has not.
      const failed = failedSources.current;
      const firstUnfailed = failed.generation === requestKey
        ? result.sources.findIndex((source) => !(source.src && failed.values.has(source.src)))
        : 0;
      setSourceIndex(firstUnfailed === -1 ? result.sources.length : Math.max(0, firstUnfailed));
      setIsLoading(false);
    });

    return () => {
      cancelled = true;
    };
  }, [candidate, effectiveOffline, remoteSrc, requestKey]);

  const advanceFailedSource = useCallback((failedSrc: string) => {
    if (failedSources.current.generation !== requestKey) return;
    const nextIndex = nextImageSourceIndex(
      sources,
      sourceIndex,
      failedSources.current.values,
      failedSrc,
    );
    if (nextIndex === null) return;
    setSourceIndex(nextIndex);
  }, [requestKey, sourceIndex, sources]);

  if (!candidate) {
    return { src: null, isLoading: false, source: null, advanceFailedSource };
  }
  if (stateRequestKey !== requestKey) {
    return { src: null, isLoading: true, source: null, advanceFailedSource };
  }

  const activeSource = sources[sourceIndex] ?? null;
  return {
    src: activeSource?.src ?? null,
    isLoading,
    source: activeSource,
    advanceFailedSource,
  };
}

/** Resolve one finite mana shard admitted by the static symbol catalog. */
export function useManaSymbolImage(
  shard: ManaSymbolShard | null,
): UseFixedVisualImageResult {
  return useFixedVisualImage(
    shard ? manaSymbolCandidate(shard) : null,
    shard ? manaSymbolSourceUrl(shard) : null,
  );
}
