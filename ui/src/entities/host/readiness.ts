import type { MessageId } from "../../shared/i18n";
import type { HardwareReport } from "./hardware";

/** Something that keeps a device from reaching this host: what it is and what to do.
    Both texts are keys of the translations. */
export type Obstacle = { id: string; text: MessageId; advice: MessageId };

/** What the hardware passport knows to stand between a device and the host. A device
    that cannot connect gives no reason of its own: the firewall drops it silently. */
export function obstacles(report: HardwareReport | null): Obstacle[] {
  const found: Obstacle[] = [];
  const inbound = report?.firewall?.inbound;
  if (inbound === "blocked")
    found.push({
      id: "firewall-blocked",
      text: "host.windows_firewall_blocks_rustyshine_devices",
      advice:
        "host.remove_rule_that_blocks_rustyshine_exe",
    });
  else if (inbound === "no_rule")
    found.push({
      id: "firewall-no-rule",
      text: "host.windows_firewall_has_no_permission_for",
      advice:
        "host.run_rustyshine_setup_exe_again_it",
    });
  return found;
}
