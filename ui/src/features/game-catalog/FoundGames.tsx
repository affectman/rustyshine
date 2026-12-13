import { useState } from "react";
import type { Game, PageProps } from "../../entities/host/model";
import { accessHeaders } from "../../entities/host/useHost";
import { tr } from "../../shared/i18n";
import { Sheet } from "../../shared/ui/Sheet";

/** A game Steam or the Epic Games Launcher installed. Mirrors `Found` in src/host/library.rs. */
type Found = Game & { store: "steam" | "epic"; cover: boolean };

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
    for (const game of found ?? []) {
      if (!chosen.has(game.name)) continue;
      const { store: _store, cover: _cover, ...entry } = game;
      const ok = await post("/games/save", { original: null, game: { ...entry, elevated: false } }, (message) =>
        setError(`${game.name}: ${message}`),
      );
      if (!ok) break;
    }
    setBusy(false);
    setFound(null);
    onClose();
  }

  const close = () => {
    setFound(null);
    setError("");
    onClose();
  };
  return (
    <Sheet open={open} onClose={close} title={tr("Игры на этом ПК")} wide>
      {loading && <p className="sheet-text">{tr("Ищем игры Steam и Epic Games…")}</p>}
      {error && (
        <p className="form-error" role="alert">
          {error}
        </p>
      )}
      {found && !found.length && (
        <p className="sheet-text">{tr("Новых игр Steam и Epic Games не найдено. Добавьте игру вручную.")}</p>
      )}
      {found && found.length > 0 && (
        <>
          <p className="sheet-text">
            {tr("Отмеченные игры появятся в каталоге. Игры Steam запускаются через Steam, обложки берутся из Steam.")}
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
                    {game.name} <span className="hint">· {game.store === "steam" ? "Steam" : "Epic Games"}</span>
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
            {tr("Добавить в каталог")} ({chosen.size})
          </button>
        )}
        <button type="button" className="action" onClick={close}>
          {tr("Закрыть")}
        </button>
      </div>
    </Sheet>
  );
}
