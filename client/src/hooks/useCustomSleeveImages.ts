import { useEffect, useState } from "react";

import { CUSTOM_SLEEVES_CHANGED_EVENT, listCustomSleeves } from "../services/customSleeves";

export function useCustomSleeveImages() {
  const [images, setImages] = useState<{ hash: string; url: string; name: string | null; shareable: boolean | undefined }[]>([]);
  useEffect(() => {
    let request = 0;
    let current: typeof images = [];
    const refresh = async () => {
      const id = ++request;
      const stored = await listCustomSleeves().catch(() => undefined);
      if (id !== request || !stored) return;
      const urls = new Map(current.map(({ hash, url }) => [hash, url]));
      const next = stored.map(({ hash, image, name, shareable }) => {
        const url = urls.get(hash) ?? URL.createObjectURL(image);
        urls.delete(hash);
        return { hash, url, name, shareable };
      });
      urls.forEach((url) => URL.revokeObjectURL(url));
      current = next;
      setImages(next);
    };
    const reload = () => { void refresh(); };
    window.addEventListener(CUSTOM_SLEEVES_CHANGED_EVENT, reload);
    window.addEventListener("focus", reload);
    reload();
    return () => {
      ++request;
      window.removeEventListener(CUSTOM_SLEEVES_CHANGED_EVENT, reload);
      window.removeEventListener("focus", reload);
      current.forEach(({ url }) => URL.revokeObjectURL(url));
    };
  }, []);
  return images;
}
