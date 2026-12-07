import { useCallback, useEffect, useRef, useState } from "react";
import { diagnostic, tr } from "../../shared/i18n";
import type { HostState, Post } from "./model";

const params = new URLSearchParams(location.hash.slice(1));
if (params.has("access")) {
  sessionStorage.setItem("rustyshine-access", params.get("access") || "");
  history.replaceState(null, "", location.pathname);
}
export function accessHeaders(): Record<string, string> {
  const access = sessionStorage.getItem("rustyshine-access");
  return access ? { "X-Rustyshine-Access": access } : {};
}

async function withDeadline<T>(
  controller: AbortController,
  timeout: number,
  message: string,
  run: (signal: AbortSignal) => Promise<T>,
): Promise<T> {
  const timer = setTimeout(() => controller.abort(Error(tr(message))), timeout);
  try {
    const result = await run(controller.signal);
    controller.signal.throwIfAborted();
    return result;
  } catch (error) {
    controller.signal.throwIfAborted();
    throw error;
  } finally {
    clearTimeout(timer);
  }
}

export function useHost() {
  const [state, setState] = useState<HostState | null>(null);
  const [offline, setOffline] = useState(false);
  const [refreshError, setRefreshError] = useState("");
  const [actionError, setActionError] = useState("");
  const [login, setLogin] = useState(false);
  const request = useRef<{ controller: AbortController; done: Promise<void> } | null>(null);
  const refresh = useCallback((force = false) => {
    if (request.current && !force) return request.current.done;
    request.current?.controller.abort();
    const controller = new AbortController();
    const current = () => request.current?.controller === controller;
    const done = withDeadline(controller, 10_000, "Истекло время ожидания ответа хоста.", async (signal) => {
      const response = await fetch("/state", {
        headers: accessHeaders(), cache: "no-store", redirect: "error", signal,
      });
      if (response.status === 401) {
        await response.body?.cancel();
        return { response, reply: null };
      }
      const reply = response.ok ? await response.json() : await response.json().catch(() => null);
      return { response, reply };
    })
      .then(({ response, reply }) => {
        if (!current()) return;
        if (response.status === 401) {
          setState(null);
          setLogin(true);
        } else if (response.ok) {
          setState(reply);
          setLogin(false);
        } else {
          if (response.status === 403) {
            setState(null);
            setLogin(false);
          }
          const fallback = response.status === 403
            ? "Откройте панель из меню Rustyshine или по ссылке владельца в файле panel-url."
            : "Нет связи с хостом";
          throw Error(diagnostic(typeof reply?.error === "string" && reply.error ? reply.error : fallback));
        }
        setOffline(false);
        setRefreshError("");
      })
      .catch((error) => {
        if (current()) {
          setOffline(true);
          if (error instanceof Error) setRefreshError(error.message);
        }
      })
      .finally(() => {
        if (current()) request.current = null;
      });
    request.current = { controller, done };
    return done;
  }, []);
  useEffect(() => {
    let mounted = true;
    let polling = false;
    let timer: ReturnType<typeof setTimeout>;
    // While a refresh is in flight, visibility changes reuse the same poll cycle.
    async function poll() {
      if (!mounted || document.hidden || polling) return;
      polling = true;
      await refresh();
      polling = false;
      if (mounted && !document.hidden) timer = setTimeout(poll, 2500);
    }
    function visibilityChanged() {
      clearTimeout(timer);
      void poll();
    }
    void poll();
    document.addEventListener("visibilitychange", visibilityChanged);
    return () => {
      mounted = false;
      clearTimeout(timer);
      document.removeEventListener("visibilitychange", visibilityChanged);
      const active = request.current;
      request.current = null;
      active?.controller.abort();
    };
  }, [refresh]);
  const post: Post = async (path, body, reject = setActionError) => {
    try {
      const { response, reply } = await withDeadline(
        new AbortController(),
        60_000,
        "Истекло время ожидания ответа хоста. Проверьте, выполнилось ли действие, прежде чем повторять запрос.",
        async (signal) => {
          const response = await fetch(path, {
            method: "POST",
            headers: {
              ...accessHeaders(),
              "Content-Type": "application/json",
              "X-Rustyshine-Token": state?.token ?? "",
            },
            body: JSON.stringify(body),
            redirect: "error",
            signal,
          });
          if (!response.ok) return { response, reply: await response.json().catch(() => null) };
          await response.arrayBuffer();
          return { response, reply: null };
        },
      );
      if (!response.ok) {
        if (response.status === 409) await refresh(true);
        reject(
          diagnostic(
            (typeof reply?.error === "string" && reply.error) ||
              tr("Хост отклонил запрос. Обновите страницу и повторите."),
          ),
          typeof reply?.field === "string" ? reply.field : undefined,
        );
        return false;
      }
      setActionError("");
      await refresh(true);
      return true;
    } catch (e) {
      reject(e instanceof Error ? e.message : String(e));
      return false;
    }
  };
  return { state, offline, error: refreshError || actionError, login, post };
}
