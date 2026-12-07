import { useEffect, useState } from "react";

import { getSharedAdapter } from "../adapter/wasm-adapter.ts";
import { ensureCardLocale, type LocalizedFace } from "../services/engineRuntime.ts";
import { useEffectiveOffline } from "../stores/connectivityStore.ts";
import type { EngineCardFace } from "./useEngineCardData.ts";

const translations = new Map<string, Promise<string | undefined>>();
const cards = new Map<string, Promise<EngineCardFace | null>>();

function translate(text: string | undefined): Promise<string | undefined> {
  if (!text) return Promise.resolve(undefined);
  const cached = translations.get(text);
  if (cached) return cached;
  const symbols: string[] = [];
  const protectedText = text.replace(/\{[^{}]+\}/g, (symbol) => {
    symbols.push(symbol);
    return `ZXQ${symbols.length - 1}QXZ`;
  });
  const params = new URLSearchParams({ client: "gtx", sl: "en", tl: "pt", dt: "t", q: protectedText });
  const promise = (async () => {
    const response = await fetch(`https://translate.googleapis.com/translate_a/single?${params}`, {
      signal: AbortSignal.timeout(8_000),
    });
    if (!response.ok) return undefined;
    const payload = await response.json() as [Array<[string]>?];
    const translated = payload[0]?.map(([part]) => part).join("");
    if (!translated || !symbols.every((_, index) => translated.includes(`ZXQ${index}QXZ`))) return undefined;
    return translated.replace(/ZXQ(\d+)QXZ/g, (marker, index: string) => symbols[Number(index)] ?? marker);
  })().catch(() => undefined);
  translations.set(text, promise);
  void promise.then((result) => { if (!result) translations.delete(text); });
  return promise;
}

export function usePortugueseCardContent(
  name: string | null,
  typeLine: string,
  tokenText: string | undefined,
): LocalizedFace | null {
  const offline = useEffectiveOffline();
  const [result, setResult] = useState<{ key: string; face: LocalizedFace }>();
  const key = JSON.stringify([name, typeLine, tokenText]);

  useEffect(() => {
    if (!name) return;
    let active = true;
    const publish = (face: LocalizedFace) => {
      if (active) setResult({ key, face });
    };

    void (async () => {
      const locale = await ensureCardLocale("pt");
      if (!active) return;
      const printed = locale.get(name.toLowerCase());
      if (printed) publish(printed);
      if (offline) return;
      let rules = tokenText;
      if (rules === undefined && printed?.oracle_text === undefined) {
        let lookup = cards.get(name);
        if (!lookup) {
          lookup = Promise.resolve()
            .then(() => getSharedAdapter().getCardFaceData(name) as Promise<EngineCardFace | null>)
            .catch(() => {
              cards.delete(name);
              return null;
            });
          cards.set(name, lookup);
        }
        rules = (await lookup)?.oracle_text ?? undefined;
      }
      if (!active) return;
      const [localizedName, localizedType, localizedRules] = await Promise.all([
        printed?.name ?? translate(name),
        printed?.type_line ?? translate(typeLine),
        printed?.oracle_text ?? translate(rules),
      ]);
      publish({
        name: localizedName,
        type_line: localizedType,
        oracle_text: localizedRules ?? (rules ? "Tradução indisponível." : undefined),
      });
    })();
    return () => { active = false; };
  }, [key, name, offline, tokenText, typeLine]);

  return result?.key === key ? result.face : null;
}
