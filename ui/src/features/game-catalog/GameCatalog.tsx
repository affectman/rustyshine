import { useState } from "react";
import type { Game, PageProps } from "../../entities/host/model";
import { diagnostic, tr } from "../../shared/i18n";
import { Check, Field, SaveForm, str } from "../../shared/ui/forms";
import { Icon } from "../../shared/ui/Icon";
import { Sheet, confirmSheet } from "../../shared/ui/Sheet";
import { coverIndex, initial } from "../../shared/ui/Tile";
import { FoundGames } from "./FoundGames";

/** The commands of a text field, one per line; empty lines are none. */
function commands(data: FormData, field: string) {
  return str(data, field).split("\n").map((line) => line.trim()).filter(Boolean);
}

function Cover({ name }: { name: string }) {
  return (
    <span className={`game-cover tile-cover c${coverIndex(name)}`} aria-hidden="true">
      <span className="tile-initial">{initial(name)}</span>
    </span>
  );
}

export function GameCatalog({ state, post }: PageProps) {
  const [editing, setEditing] = useState<Game | null | undefined>();
  const [review, setReview] = useState<Game | null>(null);
  const [approving, setApproving] = useState(false);
  const [finding, setFinding] = useState(false);
  const edit = (game: Game | null) => setEditing(game);
  const coverId = (name: string) => state.app_ids?.[name];
  const windows = state.capabilities.os === "Windows";
  return (
    <section className="games" aria-labelledby="games-title">
      <div className="games-head">
        <div>
          <h1 id="games-title" className="headline">
            {tr("common.games")}
          </h1>
          <p className="intro">
            {tr("games.rustylight_and_moonlight_list_these_games")}
          </p>
        </div>
        <div className="actions">
          {windows && (
            <button className="primary large" onClick={() => setFinding(true)}>
              <Icon name="search" />
              {tr("games.find_games_on_this_pc")}
            </button>
          )}
          <button className={(windows ? "" : "primary ") + "large"} onClick={() => edit(null)}>
            <Icon name="plus" />
            {tr("games.add_game")}
          </button>
        </div>
      </div>
      <FoundGames post={post} open={finding} onClose={() => setFinding(false)} />
      {state.game_approval_error && <p role="alert" className="form-error">{diagnostic(state.game_approval_error)}</p>}
      {review && !state.admin?.remote && (
        <section className="approval" aria-labelledby="game-approval">
          <h2 id="game-approval" className="section-title">
            {tr("games.allow_this_command_to_run_on")}
          </h2>
          <p className="hint">
            {tr("games.this_game_was_added_or_changed")}
          </p>
          <dl className="approval-list">
            {([
              ["games.name", review.name],
              ["games.game_executable", review.executable],
              ["games.launch_arguments", review.args],
              ["games.working_directory", review.working_directory],
              ...(review.before?.length ? [["games.before_game_starts", review.before] as const] : []),
              ...(review.after?.length ? [["games.after_stream", review.after] as const] : []),
            ] as const).map(([label, value]) => (
              <div key={label}>
                <dt>{tr(label)}</dt>
                <dd><code>{value === null ? tr("games.executable_directory") : JSON.stringify(value)
                  .replace(/\p{Cf}/gu, (ch) => `\\u{${ch.codePointAt(0)!.toString(16)}}`)}</code></dd>
              </div>
            ))}
          </dl>
          {review.elevated && (
            <p className="hint">
              {tr("games.game_will_run_with_administrator_rights")}
            </p>
          )}
          <div className="actions">
            <button className="primary" disabled={approving} onClick={async () => {
              setApproving(true);
              try {
                if (await post("/games/approve", { game: review })) setReview(null);
              } finally {
                setApproving(false);
              }
            }}>{tr("games.allow_launch")}</button>
            <button className="action" disabled={approving} onClick={() => setReview(null)}>{tr("common.cancel")}</button>
          </div>
        </section>
      )}
      <ul className="game-wall">
        <li className="game">
          <div className="game-tile">
            <Cover name="Desktop" />
            <span className="game-name">Desktop</span>
            <span className="game-note">{tr("games.whole_desktop")}</span>
          </div>
          <div className="game-actions" aria-hidden="true" />
        </li>
        {state.settings.games.map((g, index) => {
          const pending = state.game_approvals && !state.game_approvals[index];
          return (
            <li className={"game" + (pending ? " pending" : "")} key={g.name}>
              <div className="game-tile">
                <Cover name={g.name} />
                <span className="game-name">{g.name}</span>
                {pending && <span className="game-note">{tr("games.approval_required_on_this_pc")}</span>}
                {!pending && g.elevated && <span className="game-note">{tr("games.as_administrator")}</span>}
              </div>
              <div className="game-actions">
                <button className="action" onClick={() => edit(g)}>
                  {tr("games.edit")}
                </button>
                <button
                  className="action destructive"
                  onClick={async () => {
                    if (
                      (await confirmSheet({
                        title: tr("games.remove_name_from_catalog").replace("{name}", () => g.name),
                        action: tr("common.remove"),
                        danger: true,
                      })) &&
                      (await post("/games/remove", { game: g })) &&
                      g.name === editing?.name
                    )
                      setEditing(undefined);
                  }}
                >
                  {tr("common.remove")}
                </button>
                {pending && !state.admin?.remote && (
                  <button className="primary" disabled={approving} onClick={() => setReview(g)}>
                    {tr("games.approve_launch")}
                  </button>
                )}
              </div>
            </li>
          );
        })}
      </ul>
      <Sheet
        open={editing !== undefined}
        onClose={() => setEditing(undefined)}
        title={tr(editing ? "games.edit_game" : "games.add_game")}
        wide
      >
        {editing !== undefined && (
          <SaveForm
            key={editing?.name ?? ""}
            label={editing ? "games.save_game" : "games.add_to_catalog"}
            submit={async (d, reject) => {
              const args = str(d, "args");
              const ok = await post("/games/save", {
                original: editing,
                game: {
                  name: str(d, "name").trim(),
                  executable: str(d, "exe").trim(),
                  args: args ? args.split("\n") : [],
                  working_directory: str(d, "dir").trim() || null,
                  elevated: windows && d.get("elevated") === "on",
                  before: commands(d, "before"),
                  after: commands(d, "after"),
                },
              }, reject);
              if (ok) setEditing(undefined);
              return ok;
            }}
          >
            <Field title="games.name">
              <input
                name="name"
                required
                maxLength={128}
                defaultValue={editing?.name}
              />
            </Field>
            <Field title="games.game_executable" hint="games.full_path_to_exe_for_example">
              <input name="exe" required defaultValue={editing?.executable} />
            </Field>
            <Field
              title="games.launch_arguments"
              hint="games.enter_one_argument_per_line_spaces"
            >
              <textarea name="args" defaultValue={editing?.args.join("\n")} />
            </Field>
            <Field title="games.working_directory">
              <input name="dir" defaultValue={editing?.working_directory ?? ""} />
            </Field>
            {windows && (
              <Check
                name="elevated"
                label="games.run_as_administrator"
                hint="games.for_game_that_windows_does_not"
                defaultChecked={editing?.elevated ?? false}
              />
            )}
            {windows && (
              <details className="game-commands" open={Boolean(editing?.before?.length || editing?.after?.length)}>
                <summary>{tr("games.commands_before_and_after")}</summary>
                <p className="hint">{tr("games.commands_run_in_background")}</p>
                <Field title="games.before_game_starts" hint="games.game_waits_for_them">
                  <textarea name="before" defaultValue={editing?.before?.join("\n")} />
                </Field>
                <Field title="games.after_stream" hint="games.they_run_once_device_has_left">
                  <textarea name="after" defaultValue={editing?.after?.join("\n")} />
                </Field>
              </details>
            )}
            {editing && coverId(editing.name) !== undefined && (
              <p className="hint">
                {tr("games.cover_for_clients_save_png_up")}{" "}
                <code>covers/{coverId(editing.name)}.png</code>
              </p>
            )}
            <button
              type="button"
              className="action"
              onClick={() => setEditing(undefined)}
            >
              {tr("common.cancel")}
            </button>
          </SaveForm>
        )}
      </Sheet>
    </section>
  );
}
