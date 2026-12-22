import { useId, useRef, useState } from 'react';
import { Plus, Smartphone, Wifi } from 'lucide-react';
import { useTrackOverlay } from './modal';
import { useT } from '../lib/i18n';
import { connectionLabel } from '../lib/sessions';
import type { Device } from '../lib/types';

export function AddPhoneMenu(props: { phones: Device[]; onAdd: (serial: string) => void; onPair: () => void }) {
  const t = useT();
  const id = useId();
  const menu = useRef<HTMLDivElement>(null);
  const [open, setOpen] = useState(false);

  useTrackOverlay(open);

  const choose = (run: () => void) => {
    menu.current?.hidePopover();
    run();
  };

  return (
    <>
      <button type="button" className="emu-btn ghost lv-add-trigger" popoverTarget={id}>
        <Plus size={14} /> {t('Add phone')}
      </button>
      <div
        id={id}
        ref={menu}
        popover="auto"
        className="lv-add-menu"
        onToggle={(event) => setOpen(event.newState === 'open')}
      >
        {props.phones.map((device) => (
          <button key={device.serial} type="button" onClick={() => choose(() => props.onAdd(device.serial))}>
            <Smartphone size={13} aria-hidden="true" />
            <span>{device.model || device.serial}</span>
            <small>{t(connectionLabel(device.serial, device.transport))}</small>
          </button>
        ))}
        {props.phones.length === 0 ? <p>{t('Plug in another phone or pair it over Wi-Fi.')}</p> : null}
        <button type="button" data-divided onClick={() => choose(props.onPair)}>
          <Wifi size={13} aria-hidden="true" />
          <span>{t('Pair device')}</span>
        </button>
      </div>
    </>
  );
}
