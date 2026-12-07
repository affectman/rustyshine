/** Hash navigation shared by pages: #home, #quality, #games, #settings/<section>. */
export function go(hash: string) {
  if (location.hash !== hash) location.hash = hash;
}
