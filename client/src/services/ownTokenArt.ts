/**
 * Pictures of our own for tokens that have no official printing, so they are not
 * left as a text tile. Original work only; each is drawn from the SVG beside it
 * in `public/token-art/`. Read only after the catalog and the Scryfall search
 * have found nothing, so an official printing replaces ours by itself.
 */
// A Map, so a token named like an object property ("Constructor") finds nothing.
const OWN_TOKEN_ART = new Map([
  // Kibo, Uktabi Prince's token. One image serves the board crop and the card.
  ["banana", "/token-art/banana.webp"],
]);

/**
 * `power` is the token's, from the engine. Our pictures carry a card's type and
 * rules text, and each is of a token that is no creature: a creature that only
 * shares the name keeps the text tile.
 */
export function ownTokenArt(tokenName: string, power: number | null | undefined): string | null {
  if (power != null) return null;
  return OWN_TOKEN_ART.get(tokenName.toLowerCase()) ?? null;
}
