import type { HardwareReport } from "./hardware";

/** Something that keeps a device from reaching this host: what it is and what to do.
    Both texts are keys of the translations. */
export type Obstacle = { id: string; text: string; advice: string };

/** What the hardware passport knows to stand between a device and the host. A device
    that cannot connect gives no reason of its own: the firewall drops it silently. */
export function obstacles(report: HardwareReport | null): Obstacle[] {
  const found: Obstacle[] = [];
  const inbound = report?.firewall?.inbound;
  if (inbound === "blocked")
    found.push({
      id: "firewall-blocked",
      text: "Брандмауэр Windows блокирует Rustyshine: устройства не смогут подключиться.",
      advice:
        "Удалите правило, которое блокирует rustyshine.exe, во входящих правилах брандмауэра или разрешите Rustyshine в «Безопасность Windows → Брандмауэр и безопасность сети → Разрешить работу с приложением через брандмауэр».",
    });
  else if (inbound === "no_rule")
    found.push({
      id: "firewall-no-rule",
      text: "В брандмауэре Windows нет разрешения для Rustyshine: входящие подключения, скорее всего, закрыты.",
      advice:
        "Запустите Rustyshine-Setup.exe ещё раз — он добавит правило — или разрешите rustyshine.exe во входящих правилах брандмауэра. Если вы открыли порты своим правилом без программы, всё в порядке.",
    });
  return found;
}
