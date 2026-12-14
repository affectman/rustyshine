import type { Hardware } from "../../entities/host/hardware";
import { obstacles } from "../../entities/host/readiness";
import { tr } from "../../shared/i18n";
import { Icon } from "../../shared/ui/Icon";

/** What keeps a device from reaching this host, said where the owner waits for one:
    on Home and on the last step of the first run. Nothing when nothing is known to. */
export function Readiness({ hardware }: { hardware: Hardware | null }) {
  const found = obstacles(hardware?.report ?? null);
  if (!found.length) return null;
  return (
    <ul className="readiness" aria-label={tr("readiness.what_keeps_devices_from_connecting")}>
      {found.map((obstacle) => (
        <li key={obstacle.id} className="notice" role="alert">
          <Icon name="shield" size={18} />
          <span>
            <strong>{tr(obstacle.text)}</strong> {tr(obstacle.advice)}
          </span>
        </li>
      ))}
    </ul>
  );
}
