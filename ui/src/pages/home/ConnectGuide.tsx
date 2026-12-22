import type { Hardware } from "../../entities/host/hardware";
import type { HostState } from "../../entities/host/model";
import { moonlightAddresses, shortAddress } from "../../entities/host/network";
import { tr } from "../../shared/i18n";
import { Sheet } from "../../shared/ui/Sheet";

/** Where the owner adds this host in each client, said in place. */
export function ConnectGuide({
  state,
  hardware,
  open,
  onClose,
}: {
  state: HostState;
  hardware: Hardware | null;
  open: boolean;
  onClose: () => void;
}) {
  const base = state.network.active.base;
  const address = shortAddress(moonlightAddresses(state, hardware)[0], base);
  return (
    <Sheet open={open} onClose={onClose} title={tr("home.connect_device")} wide>
      <p className="sheet-text">
        {tr("home.computer_and_device_must_share_network")}
      </p>
      <p className="guide-address">{address}</p>
      <div className="guide">
        <section>
          <h3 className="part-title">Rustylight</h3>
          <ol>
            <li>{tr("home.open_rustylight_computer_appears_on_home")}</li>
            <li>{tr("home.choose_computer_rustylight_shows_four_digits")}</li>
            <li>{tr("home.enter_them_here_on_home_page")}</li>
          </ol>
        </section>
        <section>
          <h3 className="part-title">Moonlight</h3>
          <ol>
            <li>{tr("home.in_moonlight_press_and_enter_address")}</li>
            <li>{tr("home.choose_computer_in_list_moonlight_shows")}</li>
            <li>{tr("home.enter_pin_here_when_panel_asks")}</li>
          </ol>
        </section>
      </div>
      <p className="hint">
        {tr("home.internet_access_is_set_up_under")}
      </p>
      <div className="sheet-actions">
        <button type="button" className="primary" onClick={onClose}>
          {tr("home.got_it")}
        </button>
      </div>
    </Sheet>
  );
}
