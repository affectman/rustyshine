import type { PageProps } from "../../entities/host/model";
import { GameCatalog } from "../../features/game-catalog/GameCatalog";
import "./games.css";

export function Games(props: PageProps) {
  return <GameCatalog {...props} />;
}
