/**
 * Pictures of our own for tokens that have no official printing, so they are not
 * left as a text tile. Original work only; each is drawn from the SVG beside it
 * in `public/token-art/`. Read only after the catalog and the Scryfall search
 * have found nothing, so an official printing replaces ours by itself.
 */
const OWN_TOKEN_ART: Record<string, string> = {
  // Kibo, Uktabi Prince's token. One image serves the board crop and the card.
  banana: "/token-art/banana.webp",
};

export function ownTokenArt(tokenName: string): string | null {
  return OWN_TOKEN_ART[tokenName.toLowerCase()] ?? null;
}
