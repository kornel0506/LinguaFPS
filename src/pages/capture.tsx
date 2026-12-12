import { useEffect, useRef, useState, type PointerEvent } from 'react';
import { Scan, RefreshCw, MonitorPlay, MousePointer2 } from 'lucide-react';
import { api } from '../api';
import { useT } from '../i18n';
import type { Preprocess, Region, Settings, Snapshot, Target } from '../types';
import { sourceKey } from '../types';
import { Button, Card, Check, Empty, Field, NumberField } from '../ui';

export type EditProps = { settings: Settings; change: (delta: Partial<Settings>) => void; notify: (error: unknown) => void };
const clip = (value: number) => Math.max(0, Math.min(1, value));
type Point = {x: number; y: number};
const regionBetween = (start: Point, end: Point): Region => ({
  x: Math.min(start.x, end.x), y: Math.min(start.y, end.y),
  width: Math.abs(start.x - end.x), height: Math.abs(start.y - end.y),
});

export function CapturePage({ settings, change, notify }: EditProps) {
  const t = useT();
  const [targets, setTargets] = useState<Target[]>([]);
  const [languages, setLanguages] = useState<string[]>([]);
  const [snapshot, setSnapshot] = useState<Snapshot>();
  const [full, setFull] = useState(false);
  const [busy, setBusy] = useState(false);
  const [stream, setStream] = useState(false);
  const [draft, setDraft] = useState<Region>();
  const anchor = useRef<Point | null>(null);
  const source = sourceKey(settings.source);
  const refresh = () => api.targets().then(setTargets).catch(notify);
  useEffect(() => { void refresh(); void api.languages().then(setLanguages).catch(notify); }, []);
  useEffect(() => { setSnapshot(undefined); setFull(false); setStream(false); }, [source]);

  const frame = async (entire: boolean, recognize: boolean) => {
    setStream(false);
    setBusy(true);
    try {
      const result = await api.preview(settings, entire, recognize);
      setFull(entire);
      setSnapshot(result);
    } catch (error) { notify(error); }
    finally { setBusy(false); }
  };
  useEffect(() => {
    if (!stream || !settings.source) return;
    let disposed = false;
    let timer: number | undefined;
    const poll = async () => {
      try {
        const next = await api.preview(settings, false, false);
        if (!disposed) {
          setSnapshot(next);
          timer = window.setTimeout(poll, 550);
        }
      } catch (error) {
        if (!disposed) { setStream(false); notify(error); }
      }
    };
    timer = window.setTimeout(poll, 80);
    return () => { disposed = true; clearTimeout(timer); };
  }, [stream, settings]);

  const point = (event: PointerEvent<HTMLDivElement>) => {
    const bounds = event.currentTarget.getBoundingClientRect();
    return { x: clip((event.clientX - bounds.left) / bounds.width), y: clip((event.clientY - bounds.top) / bounds.height) };
  };
  const finish = (event: PointerEvent<HTMLDivElement>) => {
    if (!anchor.current) return;
    const selected = regionBetween(anchor.current, point(event));
    if (selected.width >= 0.005 && selected.height >= 0.005) change({ region: selected });
    anchor.current = null;
    setDraft(undefined);
  };
  const prep = (delta: Partial<Preprocess>) => change({ preprocess: { ...settings.preprocess, ...delta } });
  const region = draft ?? settings.region;
  return <div className="stack">
    <Card title={t('Capture source')} action={<Button compact onClick={refresh}><RefreshCw size={14} />{t('Refresh')}</Button>}>
      <div className="form-row">
        <select aria-label={t('Capture source')} value={source} disabled={busy} onChange={event => change({ source: targets.find(target => sourceKey(target.source) === event.target.value)?.source ?? null })}>
          <option value="">{t('Select a window or display')}</option>
          {source && !targets.some(target => sourceKey(target.source) === source) && <option value={source}>{t('Unavailable')}</option>}
          {targets.map(target => <option key={sourceKey(target.source)} value={sourceKey(target.source)}>{target.name}</option>)}
        </select>
        <Button onClick={() => api.testScreen().then(testSource => {change({source:testSource});return refresh();}).catch(notify)}><MonitorPlay size={16} />{t('Open subtitle test window')}</Button>
      </div>
      <p className="hint">Windows Graphics Capture</p>
    </Card>
    <Card title={t('Capture preview')}>
      <div className="toolbar">
        <Button disabled={!source || busy} onClick={() => void frame(true,false)}><MousePointer2 size={15} />{t('Select region')}</Button>
        <Button disabled={!source || busy} onClick={() => void frame(false,false)}>{t('Preview region')}</Button>
        <Button disabled={!source || busy} onClick={() => {setFull(false); setStream(!stream);}}>{t(stream ? 'Stop preview' : 'Live preview')}</Button>
        <Button variant="primary" disabled={!source || busy} onClick={() => void frame(false,true)}><Scan size={16} />{t('Test OCR')}</Button>
      </div>
      {busy && <div className="skeleton" aria-label={t('Checking…')} />}
      {snapshot ? <div className={'capture-image ' + (full ? 'selecting' : '')}
        onPointerDown={event => { if (!full) return; event.currentTarget.setPointerCapture(event.pointerId); anchor.current = point(event); }}
        onPointerMove={event => { if (anchor.current) setDraft(regionBetween(anchor.current,point(event))); }}
        onPointerUp={finish} onPointerCancel={() => { anchor.current = null; setDraft(undefined); }}>
        <img src={snapshot.image} alt={t('Capture preview')} draggable={false} />
        {full && <div className="capture-region" style={{left: region.x * 100 + '%', top: region.y * 100 + '%', width: region.width * 100 + '%', height: region.height * 100 + '%'}} />}
      </div> : <Empty>{t('Select a source and capture a frame to draw the subtitle region.')}</Empty>}
      {full && snapshot && <p className="hint">{t('Drag a box around the subtitles in the captured frame.')}</p>}
      <p className="hint">{t('Keep the usual dialogue positions inside the selection. If subtitles move outside it, adjust the region and restart translation.')}</p>
      {snapshot && !full && snapshot.raw !== '' && <div className="columns two"><div className="readout"><small>{t('Raw OCR')}</small>{snapshot.raw}</div><div className="readout"><small>{t('Clean source')}</small>{snapshot.clean || '—'}</div></div>}
      <div className="region-fields">
        {(['x','y','width','height'] as const).map(key => <NumberField key={key} label={key} value={settings.region[key]} min={0} max={1} step={0.005} change={value => change({region:{...settings.region,[key]:value}})} />)}
      </div>
    </Card>
    <div className="columns two">
      <Card title={t('OCR settings')}>
        <div className="fields">
          <Field label={t('Windows OCR engine')}><select value={settings.ocrLanguage} onChange={e => change({ ocrLanguage:e.target.value })}>
            <option value="auto">{t('Automatic language')}</option>
            {settings.ocrLanguage !== 'auto' && !languages.includes(settings.ocrLanguage) && <option value={settings.ocrLanguage}>{settings.ocrLanguage} · {t('Unavailable')}</option>}
            {languages.map(lang => <option key={lang}>{lang}</option>)}
          </select></Field>
          {/^(en(?:[-_]|$)|english$)/i.test(settings.sourceLanguage)&&<Check label={t('Check English subtitles with PaddleOCR')} value={settings.refineEnglishOcr} change={refineEnglishOcr=>change({refineEnglishOcr})}/>}
          <NumberField label={t('Capture interval (ms)')} min={80} max={3000} step={10} value={settings.intervalMs} change={intervalMs => change({intervalMs})} />
          <NumberField label={t('Stability (frames)')} min={1} max={4} value={settings.stabilityFrames} change={stabilityFrames => change({stabilityFrames})} />
          <NumberField label={t('Similarity')} min={0.7} max={1} step={0.01} value={settings.similarity} change={similarity => change({similarity})} />
        </div>
        <p className="hint">{t('Windows OCR does not expose confidence scores.')}</p>
      </Card>
      <Card title={t('Preprocessing')}>
        <div className="fields">
          <NumberField label={t('Upscale')} min={1} max={4} value={settings.preprocess.upscale} change={upscale => prep({upscale})} />
          <NumberField label={t('Contrast')} min={-50} max={90} value={settings.preprocess.contrast} change={contrast => prep({contrast})} />
          <NumberField label={t('Threshold (0 = off)')} min={0} max={255} value={settings.preprocess.threshold} change={threshold => prep({threshold})} />
          <Check label={t('Grayscale')} value={settings.preprocess.grayscale} change={grayscale => prep({grayscale})} />
          <Check label={t('Denoise')} value={settings.preprocess.denoise} change={denoise => prep({denoise})} />
          <Check label={t('Bright text filter')} value={settings.preprocess.brightText} change={brightText => prep({brightText})} />
        </div>
      </Card>
    </div>
  </div>;
}
