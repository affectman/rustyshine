import { useState } from "react";
import type { Game, PageProps } from "../../entities/host/model";
import { accessHeaders } from "../../entities/host/useHost";
import { tr } from "../../shared/i18n";
import { Sheet } from "../../shared/ui/Sheet";

/** A game Steam, the Epic Games Launcher, Battle.net, GOG or Ubisoft Connect installed, or an
    app set up in Sunshine or Apollo.
    Mirrors `Found` in src/host/library.rs. */
type Found = Game & { store: "steam" | "epic" | "battlenet" | "gog" | "ubisoft" | "sunshine" | "apollo"; cover: boolean };

const STORES: Record<Found["store"], string> = {
  steam: "Steam",
  epic: "Epic Games",
  battlenet: "Battle.net",
  gog: "GOG",
  ubisoft: "Ubisoft Connect",
  sunshine: "Sunshine",
  apollo: "Apollo",
};

/** "Find games on this PC": what the launchers installed, ticked by default, added to the
    catalog in one go. Each game is then approved here on the PC, as any other. */
export function FoundGames({ post, open, onClose }: Pick<PageProps, "post"> & { open: boolean; onClose: () => void }) {
  const [found, setFound] = useState<Found[] | null>(null);
  const [chosen, setChosen] = useState<Set<string>>(new Set());
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const [loading, setLoading] = useState(false);

  async function look() {
    setLoading(true);
    setError("");
    try {
      const response = await fetch("/games/found", { headers: accessHeaders(), cache: "no-store", redirect: "error" });
      if (!response.ok) throw new Error(await response.text());
      const games = ((await response.json()).games ?? []) as Found[];
      setFound(games);
      setChosen(new Set(games.map((game) => game.name)));
    } catch (problem) {
      setError(problem instanceof Error ? problem.message : String(problem));
    } finally {
      setLoading(false);
    }
  }

  if (open && found === null && !loading && !error) void look();

  async function add() {
    setBusy(true);
    setError("");
    const added = new Set<string>();
    let failed = false;
    for (const game of found ?? []) {
      if (!chosen.has(game.name)) continue;
      const { store: _store, cover: _cover, ...entry } = game;
      const ok = await post("/games/save", { original: null, game: { ...entry, elevated: false } }, (message) =>
        setError(`${game.name}: ${message}`),
      );
      if (!ok) {
        failed = true;
        break;
      }
      added.add(game.name);
    }
    setBusy(false);
    if (!failed) {
      setFound(null);
      onClose();
      return;
    }
    // The sheet stays with the error: what was saved leaves the list, the rest stays
    // ticked for another try, so nothing is added twice.
    setFound((list) => (list ?? []).filter((game) => !added.has(game.name)));
    setChosen((names) => new Set([...names].filter((name) => !added.has(name))));
  }

  const close = () => {
    setFound(null);
    setError("");
    onClose();
  };
  return (
    <Sheet open={open} onClose={close} title={tr("games.games_on_this_pc")} wide>
      {loading && <p className="sheet-text">{tr("games.looking_for_steam_and_epic_games")}</p>}
      {error && (
        <p className="form-error" role="alert">
          {error}
        </p>
      )}
      {found && !found.length && (
        <p className="sheet-text">{tr("games.no_new_steam_or_epic_games")}</p>
      )}
      {found && found.length > 0 && (
        <>
          <p className="sheet-text">
            {tr("games.games_you_tick_join_catalog_steam")}
          </p>
          <ul className="found-games">
            {found.map((game) => (
              <li key={game.name}>
                <label className="check">
                  <input
                    type="checkbox"
                    checked={chosen.has(game.name)}
                    onChange={(event) => {
                      const next = new Set(chosen);
                      if (event.target.checked) next.add(game.name);
                      else next.delete(game.name);
                      setChosen(next);
                    }}
                  />
                  <span>
                    {game.name} <span className="hint">· {STORES[game.store] ?? game.store}</span>
                  </span>
                </label>
              </li>
            ))}
          </ul>
        </>
      )}
      <div className="sheet-actions">
        {found && found.length > 0 && (
          <button type="button" className="primary" disabled={busy || !chosen.size} onClick={add}>
            {tr("games.add_to_catalog")} ({chosen.size})
          </button>
        )}
        <button type="button" className="action" onClick={close}>
          {tr("games.close")}
        </button>
      </div>
    </Sheet>
  );
}
