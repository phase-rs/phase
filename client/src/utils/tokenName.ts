/**
 * The name a printed token card has. CR 111.4 names a token its effect leaves unnamed after its
 * subtypes plus the word "Token" ("Octopus Token"); the printed card and every art source leave that
 * word out ("Octopus"). A token named only "Token" keeps its name.
 */
export function tokenArtName(name: string): string {
  return name.replace(/(?<=\S) Token$/, "");
}
