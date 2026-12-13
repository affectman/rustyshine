import { useState } from "react";
import type { Game, PageProps } from "../../entities/host/model";
import { diagnostic, tr } from "../../shared/i18n";
import { Check, Field, SaveForm, str } from "../../shared/ui/forms";
import { Icon } from "../../shared/ui/Icon";
import { Sheet, confirmSheet } from "../../shared/ui/Sheet";
import { coverIndex, initial } from "../../shared/ui/Tile";
import { FoundGames } from "./FoundGames";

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
            {tr("Игры")}
          </h1>
          <p className="intro">
            {tr("Rustylight и Moonlight показывают эти игры рядом с рабочим столом. Игры запускаются с обычными правами владельца компьютера, а отмеченные — с правами администратора.")}
          </p>
        </div>
        <div className="actions">
          {windows && (
            <button className="primary large" onClick={() => setFinding(true)}>
              <Icon name="search" />
              {tr("Найти игры на этом ПК")}
            </button>
          )}
          <button className={(windows ? "" : "primary ") + "large"} onClick={() => edit(null)}>
            <Icon name="plus" />
            {tr("Добавить игру")}
          </button>
        </div>
      </div>
      <FoundGames post={post} open={finding} onClose={() => setFinding(false)} />
      {state.game_approval_error && <p role="alert" className="form-error">{diagnostic(state.game_approval_error)}</p>}
      {review && !state.admin?.remote && (
        <section className="approval" aria-labelledby="game-approval">
          <h2 id="game-approval" className="section-title">
            {tr("Разрешить запуск этой команды на ПК?")}
          </h2>
          <p className="hint">
            {tr("Игру добавили или изменили. Проверьте, что команда та, которую вы ожидаете: Rustyshine запустит её по запросу клиента.")}
          </p>
          <dl className="approval-list">
            {([
              ["Название", review.name],
              ["Путь к игре", review.executable],
              ["Аргументы запуска", review.args],
              ["Рабочая папка", review.working_directory],
            ] as const).map(([label, value]) => (
              <div key={label}>
                <dt>{tr(label)}</dt>
                <dd><code>{value === null ? tr("Каталог исполняемого файла") : JSON.stringify(value)
                  .replace(/\p{Cf}/gu, (ch) => `\\u{${ch.codePointAt(0)!.toString(16)}}`)}</code></dd>
              </div>
            ))}
          </dl>
          {review.elevated && (
            <p className="hint">
              {tr("Игра запустится с правами администратора. Windows попросит подтвердить это решение.")}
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
            }}>{tr("Разрешить запуск")}</button>
            <button className="action" disabled={approving} onClick={() => setReview(null)}>{tr("Отменить")}</button>
          </div>
        </section>
      )}
      <ul className="game-wall">
        <li className="game">
          <div className="game-tile">
            <Cover name="Desktop" />
            <span className="game-name">Desktop</span>
            <span className="game-note">{tr("Весь рабочий стол")}</span>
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
                {pending && <span className="game-note">{tr("Требуется подтверждение на этом ПК")}</span>}
                {!pending && g.elevated && <span className="game-note">{tr("От имени администратора")}</span>}
              </div>
              <div className="game-actions">
                <button className="action" onClick={() => edit(g)}>
                  {tr("Изменить")}
                </button>
                <button
                  className="action destructive"
                  onClick={async () => {
                    if (
                      (await confirmSheet({
                        title: tr("Удалить «{name}» из каталога?").replace("{name}", () => g.name),
                        action: tr("Удалить"),
                        danger: true,
                      })) &&
                      (await post("/games/remove", { game: g })) &&
                      g.name === editing?.name
                    )
                      setEditing(undefined);
                  }}
                >
                  {tr("Удалить")}
                </button>
                {pending && !state.admin?.remote && (
                  <button className="primary" disabled={approving} onClick={() => setReview(g)}>
                    {tr("Подтвердить запуск")}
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
        title={tr(editing ? "Изменить игру" : "Добавить игру")}
        wide
      >
        {editing !== undefined && (
          <SaveForm
            key={editing?.name ?? ""}
            label={editing ? "Сохранить игру" : "Добавить в каталог"}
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
                },
              }, reject);
              if (ok) setEditing(undefined);
              return ok;
            }}
          >
            <Field title="Название">
              <input
                name="name"
                required
                maxLength={128}
                defaultValue={editing?.name}
              />
            </Field>
            <Field title="Путь к игре" hint="Полный путь к .exe, например C:\Games\WoW\Wow.exe.">
              <input name="exe" required defaultValue={editing?.executable} />
            </Field>
            <Field
              title="Аргументы запуска"
              hint="Каждый аргумент с новой строки. Пробелы внутри строки сохраняются."
            >
              <textarea name="args" defaultValue={editing?.args.join("\n")} />
            </Field>
            <Field title="Рабочая папка">
              <input name="dir" defaultValue={editing?.working_directory ?? ""} />
            </Field>
            {windows && (
              <Check
                name="elevated"
                label="Запускать от имени администратора"
                hint="Для игры, которую Windows не запускает без прав администратора. После сохранения подтвердите запуск на этом ПК: Windows спросит разрешение."
                defaultChecked={editing?.elevated ?? false}
              />
            )}
            {editing && coverId(editing.name) !== undefined && (
              <p className="hint">
                {tr("Обложка для клиентов: сохраните PNG до 512 КиБ в профиле Rustyshine как")}{" "}
                <code>covers/{coverId(editing.name)}.png</code>
              </p>
            )}
            <button
              type="button"
              className="action"
              onClick={() => setEditing(undefined)}
            >
              {tr("Отменить")}
            </button>
          </SaveForm>
        )}
      </Sheet>
    </section>
  );
}
