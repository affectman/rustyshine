import type { HostState } from "../../entities/host/model";
import { moonlightAddresses, shortAddress } from "../../entities/host/network";
import { tr } from "../../shared/i18n";
import { Sheet } from "../../shared/ui/Sheet";

/** Where the owner adds this host in each client, said in place. */
export function ConnectGuide({
  state,
  open,
  onClose,
}: {
  state: HostState;
  open: boolean;
  onClose: () => void;
}) {
  const base = state.network.active.base;
  const address = shortAddress(moonlightAddresses(state)[0], base);
  return (
    <Sheet open={open} onClose={onClose} title={tr("Подключить устройство")} wide>
      <p className="sheet-text">
        {tr("Компьютер и устройство должны быть в одной сети или в одном VPN. Адрес этого компьютера:")}
      </p>
      <p className="guide-address">{address}</p>
      <div className="guide">
        <section>
          <h3 className="part-title">Rustylight</h3>
          <ol>
            <li>{tr("Откройте Rustylight. Компьютер появится на главной сам; если нет — «Ввести адрес».")}</li>
            <li>{tr("Выберите компьютер. Rustylight покажет четыре цифры.")}</li>
            <li>{tr("Введите их здесь, на главной панели. Или отсканируйте QR-код с экрана Rustylight телефоном.")}</li>
          </ol>
        </section>
        <section>
          <h3 className="part-title">Moonlight</h3>
          <ol>
            <li>{tr("В Moonlight нажмите «+» и введите адрес выше.")}</li>
            <li>{tr("Выберите компьютер в списке. Moonlight покажет PIN.")}</li>
            <li>{tr("Введите PIN здесь, когда панель попросит.")}</li>
          </ol>
        </section>
      </div>
      <p className="hint">
        {tr("Через интернет подключение настраивается в разделе «Настройки → Сеть».")}
      </p>
      <div className="sheet-actions">
        <button type="button" className="primary" onClick={onClose}>
          {tr("Понятно")}
        </button>
      </div>
    </Sheet>
  );
}
