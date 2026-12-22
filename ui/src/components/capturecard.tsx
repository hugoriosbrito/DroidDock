import { useEffect, useRef, useState } from 'react';
import { Copy, FolderOpen, Video, X } from 'lucide-react';
import { IconButton, StatefulButton } from './kit';
import { api } from '../lib/api';
import { useT } from '../lib/i18n';
import type { Capture, NoticeTone } from '../lib/types';

const TITLES: Record<Capture['kind'], string> = {
  screenshot: 'Screenshot saved',
  recording: 'Recording saved',
  replay: 'Replay saved'
};

export function CaptureCard(props: {
  capture: Capture;
  onClose: () => void;
  notify: (tone: NoticeTone, text: string) => void;
}) {
  const t = useT();
  const { capture, notify } = props;
  const [preview, setPreview] = useState('');
  const name = capture.path.split(/[\\/]/).pop() ?? capture.path;
  const title = t(TITLES[capture.kind]);

  useEffect(() => {
    setPreview('');
    if (capture.kind !== 'screenshot') return undefined;
    let current = true;
    api
      .readImageDataUrl(capture.path)
      .then((url) => {
        if (current) setPreview(url);
      })
      .catch((error) => console.warn('read_image_data_url', error));
    return () => {
      current = false;
    };
  }, [capture]);

  const copy = async () => {
    try {
      await api.copyFileToClipboard(capture.path);
      notify('success', t('Copied. Paste it with Ctrl+V.'));
    } catch (error) {
      notify('error', t('Could not copy. {error}', { error: String(error) }));
      throw error;
    }
  };

  const reveal = async () => {
    try {
      await api.revealInFolder(capture.path);
    } catch (error) {
      notify('error', t('Could not open the folder. {error}', { error: String(error) }));
    }
  };

  const latestCopy = useRef(copy);
  latestCopy.current = copy;

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (!(event.ctrlKey || event.metaKey) || event.shiftKey || event.altKey) return;
      if (event.key.toLowerCase() !== 'c' || window.getSelection()?.toString()) return;
      const target = event.target as HTMLElement | null;
      if (target?.closest('input, textarea, [contenteditable="true"], .mirror-host')) return;
      event.preventDefault();
      void latestCopy.current().catch((error) => console.warn('copy_file_to_clipboard', error));
    };
    document.addEventListener('keydown', onKey);
    return () => document.removeEventListener('keydown', onKey);
  }, []);

  return (
    <section className="notice capture-card" aria-label={title}>
      <div className="capture-thumb" aria-hidden="true">
        {preview ? <img src={preview} alt="" /> : <Video size={18} />}
      </div>
      <div className="capture-body">
        <b role="status">{title}</b>
        <span className="mono" data-tip={capture.path}>
          {name}
        </span>
        <div className="capture-actions">
          <StatefulButton size="sm" onAction={copy} data-tip={t('Copy (Ctrl+C)')}>
            <Copy size={12} /> {t('Copy')}
          </StatefulButton>
          <button type="button" className="emu-btn sm ghost" onClick={() => void reveal()}>
            <FolderOpen size={12} /> {t('Show in folder')}
          </button>
        </div>
      </div>
      <IconButton size="sm" tip={t('Close')} aria-label={t('Close')} onClick={props.onClose}>
        <X size={13} />
      </IconButton>
    </section>
  );
}
