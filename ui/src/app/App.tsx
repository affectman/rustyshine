import { useEffect, useState } from "react";
import { Home } from "../pages/home/Home";
import { Quality } from "../pages/quality/Quality";
import { Games } from "../pages/games/Games";
import { Settings } from "../pages/settings/Settings";
import { Welcome } from "../pages/welcome/Welcome";
import { useHost } from "../entities/host/useHost";
import { useHardware } from "../entities/host/hardware";
import { statusText } from "../entities/host/status";
import { useMode, type Mode } from "../entities/mode/useMode";
import { language, languages, tr, type MessageId } from "../shared/i18n";
import { Field, SaveForm, str } from "../shared/ui/forms";
import { Mark } from "../shared/ui/Icon";
import { Segmented } from "../shared/ui/Segmented";
import { ConfirmHost } from "../shared/ui/Sheet";
import { go } from "../shared/router";

export type Page = "home" | "quality" | "games" | "settings";
export type Route = { page: Page; section: string | null; welcome: boolean };

function readRoute(): Route {
  const hash = location.hash.replace(/^#\/?/, "");
  const [page, section] = hash.split(/[/?]/, 2);
  switch (page) {
    case "quality":
    case "games":
      return { page, section: null, welcome: false };
    case "settings":
      return { page, section: section || null, welcome: false };
    case "welcome":
      return { page: "home", section: null, welcome: true };
    default:
      return { page: "home", section: null, welcome: false };
  }
}

function useRoute() {
  const [route, setRoute] = useState(readRoute);
  useEffect(() => {
    const update = () => setRoute(readRoute());
    addEventListener("hashchange", update);
    return () => removeEventListener("hashchange", update);
  }, []);
  return route;
}


const modes = [
  ["simple", "app.simple"],
  ["manual", "app.manual"],
] as const;

export function App() {
  const { state, post, offline, error, login } = useHost();
  const [mode, setMode] = useMode();
  const route = useRoute();
  const [wizardClosed, setWizardClosed] = useState(false);
  const wizard =
    !login &&
    state !== null &&
    (route.welcome || (state.onboarding?.done === false && !wizardClosed));
  // The passport is read once the host answers; later /state polls only
  // carry its revision, and a new revision fetches it again.
  const { hardware } = useHardware(state?.hardware?.revision, state !== null && !login);
  useEffect(() => {
    document.documentElement.lang = language;
    document.title = tr("app.rustyshine_host_control");
  }, []);
  const tabs: [Page, MessageId][] = [
    ["home", "app.home"],
    ["quality", "common.quality"],
    ...(state?.capabilities.games ? [["games", "common.games"] as [Page, MessageId]] : []),
    ["settings", "common.settings"],
  ];
  const live = state?.session.active;
  const finishWizard = async () => {
    setWizardClosed(true);
    if (route.welcome) go("#home");
    if (state?.onboarding?.done === false) await post("/onboarding", { done: true });
  };
  return (
    <>
      <header className="topbar">
        <a className="brand" href="#home" aria-label="Rustyshine">
          <Mark />
          <span className="wordmark">RUSTYSHINE</span>
        </a>
        {!login && !wizard && (
          <nav className="tabs" aria-label={tr("app.navigation")}>
            {tabs.map(([page, label]) => (
              <a
                key={page}
                href={"#" + page}
                aria-current={route.page === page ? "page" : undefined}
              >
                {tr(label)}
              </a>
            ))}
          </nav>
        )}
        <div className="topbar-tools">
          {!login && state && !wizard && (
            <Segmented<Mode>
              label={tr("app.panel_mode")}
              className="mode-switch"
              value={mode}
              options={modes.map(([id, text]) => [id, tr(text)] as const)}
              onChange={setMode}
            />
          )}
          <select
            id="language"
            className="language"
            aria-label={tr("app.panel_language")}
            value={language}
            onChange={(e) => {
              try {
                localStorage.setItem("rustyshine-language", e.target.value);
              } catch {
                // Without storage the page keeps its language.
              }
              location.reload();
            }}
          >
            {languages.map(([code, name]) => (
              <option key={code} value={code} title={name}>
                {code.toUpperCase()}
              </option>
            ))}
          </select>
          {state?.admin?.remote && (
            <button className="ghost" onClick={() => void post("/admin/logout", {})}>
              {tr("app.sign_out")}
            </button>
          )}
        </div>
      </header>
      {!login && (
        <div className={"session" + (offline ? " offline" : live ? " live" : "")}>
          <span
            id="indicator"
            className={"dot " + (offline ? "warn" : live ? "live" : state ? "" : "idle")}
          />
          <p role="status">
            {offline
              ? tr("app.rustyshine_is_unreachable_check_that_host")
              : state
                ? statusText(state)
                : tr("app.connecting_to_host")}
          </p>
        </div>
      )}
      {error && (
        <p id="message" className="toast error" role="alert">
          {error}
        </p>
      )}
      <main className="page">
        {login ? (
          <section className="login">
            <h1 className="caps">{tr("common.owner_panel")}</h1>
            <p className="muted">
              {tr("app.enter_password_set_in_local_rustyshine")}
            </p>
            <SaveForm
              label="app.sign_in"
              submit={async (d) => post("/admin/login", { password: str(d, "password") })}
            >
              <Field title="common.owner_password">
                <input
                  type="password"
                  name="password"
                  required
                  autoComplete="current-password"
                />
              </Field>
            </SaveForm>
          </section>
        ) : !state ? (
          <section className="loading" aria-hidden="true">
            <span className="spinner" />
          </section>
        ) : wizard ? (
          <Welcome state={state} post={post} hardware={hardware} finish={finishWizard} />
        ) : (
          <>
            <div hidden={route.page !== "home"}>
              <Home state={state} post={post} mode={mode} hardware={hardware} />
            </div>
            <div hidden={route.page !== "quality"}>
              <Quality state={state} post={post} mode={mode} hardware={hardware} />
            </div>
            {state.capabilities.games && (
              <div hidden={route.page !== "games"}>
                <Games state={state} post={post} />
              </div>
            )}
            <div hidden={route.page !== "settings"}>
              <Settings
                state={state}
                post={post}
                mode={mode}
                setMode={setMode}
                section={route.section}
                hardware={hardware}
              />
            </div>
          </>
        )}
      </main>
      <ConfirmHost />
    </>
  );
}
