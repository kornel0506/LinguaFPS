import { useEffect, useState } from 'react';
import { Activity, Captions, Eye, Pause, Play, Square, ScanLine, Gauge, Monitor } from 'lucide-react';
import { api } from '../api';
import { useT } from '../i18n';
import { bytes, milliseconds, type DeviceMetrics, type Live } from '../types';
import { Button, Card, Empty, Stat, Status } from '../ui';

const stages: Record<Live['stage'], string> = {
  starting:'Starting',watching:'Watching',translating:'Translating',displaying:'Displaying',paused:'Paused',retry:'Translation error',stopped:'Stopped',
};
export const stageLabel = (live?: Live) => live ? stages[live.stage] : 'Idle';
export const cacheRate = (live?: Live) => {
  const metrics = live?.metrics;
  return metrics?.translated ? (metrics.cacheHits / metrics.translated * 100).toFixed(0) + '%' : '—';
};

export type SessionProps = {
  live?: Live; running: boolean; busy: boolean; start: () => void; control: (action: string) => void;
};
export function SessionButtons({ live, running, busy, start, control, canStart = true }: SessionProps & { canStart?: boolean }) {
  const t = useT();
  return <div className="inline">
    {running ? <>
      <Button disabled={busy} onClick={() => control('pause')}>
        {live?.stage === 'paused' ? <Play size={16}/> : <Pause size={16}/>}
        {t(live?.stage === 'paused' ? 'Resume' : 'Pause')}
      </Button>
      <Button variant="danger" disabled={busy} onClick={() => control('stop')}><Square size={15}/>{t('Stop')}</Button>
    </> : <Button variant="primary" disabled={busy || !canStart} onClick={start}><Play size={16} fill="currentColor"/>{t('Start translation')}</Button>}
  </div>;
}

export function LivePage({ live, running, preview, control, ...session }: SessionProps & { preview: string | null }) {
  const t=useT();
  const output = [['Raw OCR',live?.raw],['Clean source',live?.clean],['Translation',live?.translated]] as const;
  return <div className="stack">
    <Card title={t('Session')} action={<SessionButtons {...session} live={live} running={running} control={control}/>}>
      <div className="toolbar">
        <Status active={running}>{t(stageLabel(live))}</Status>
        {running && <>
          <Button compact onClick={() => control('overlay')}><Eye size={15}/>{t('Toggle overlay')}</Button>
          <Button compact onClick={() => control('original')}><Captions size={15}/>{t('Toggle original')}</Button>
          <Button compact disabled={live?.stage==='paused'} onClick={() => control('manual')}><ScanLine size={15}/>{t('Translate now')}</Button>
        </>}
      </div>
      {live?.error && <p className="warning">{live.error}</p>}
      {live?.overlayNotice && <p className="hint">{t(live.overlayNotice)}</p>}
    </Card>
    <Card title={t('Live preview')} action={<Monitor size={17} className="muted"/>}>
      {preview ? <div className="capture-image"><img src={preview} alt={t('Capture preview')}/></div> :
        <Empty>{t(running ? 'No frame yet.' : 'Press Start to begin watching the selected subtitle region.')}</Empty>}
    </Card>
    <div className="columns three">{output.map(([name,value]) => <Card key={name} title={t(name)}><div className="readout">{value || '—'}</div></Card>)}</div>
    <div className="stat-grid three"><Stat label={t('Latency')} value={milliseconds(live?.metrics.totalMs)}/>
      <Stat label={t('Cache hit')} value={live?.translated ? (live.cached ? '✓' : '—') : '—'}/>
      <Stat label={t('OCR and preprocessing')} value={milliseconds(live?.metrics.ocrMs)}/></div>
    <p className="hint">{t('Windows OCR does not expose confidence scores.')}</p>
  </div>;
}
export function PerformancePage({ live, notify }: { live?: Live; notify: (error: unknown) => void }) {
  const t=useT();
  const [device, setDevice]=useState<DeviceMetrics>();
  useEffect(() => {
    let destroyed=false;
    const sample=() => api.metrics().then(value => { if (!destroyed) setDevice(value); }).catch(error => { if (!destroyed) notify(error); });
    void sample();
    const interval=setInterval(sample,3500);
    return () => { destroyed=true; clearInterval(interval); };
  }, []);
  const m=live?.metrics;
  const values: [string,string][] = [
    ['Replacement processing',milliseconds(m?.effectMs)], ['Capture copy',milliseconds(m?.captureMs)], ['OCR and preprocessing',milliseconds(m?.ocrMs)],
    ['Model inference',milliseconds(m?.inferenceMs)], ['Translation request',milliseconds(m?.translationMs)],
    ['End-to-end latency',milliseconds(m?.totalMs)], ['Avg. end-to-end',milliseconds(m?.averageMs)],
    ['Cache hit rate',cacheRate(live)], ['Throughput / min',m?.elapsedSeconds ? ((m.translated/m.elapsedSeconds)*60).toFixed(1) : '—'],
    ['Session duration',m ? Math.floor(m.elapsedSeconds)+' s' : '—'],
  ];
  return <div className="stack">
    <Card title={t('Session metrics')} action={<Gauge size={18}/>}><div className="stat-grid three">
      {values.map(([label,value]) => <Stat key={label} label={t(label)} value={value}/>)}
    </div></Card>
    <Card title={t('System resources')} action={<Activity size={18}/>}><div className="stat-grid three">
      <Stat label={t('CPU usage')} value={device ? device.cpuPercent.toFixed(1)+'%' : '—'}/>
      <Stat label={t('Memory used')} value={device ? bytes(device.memoryUsed)+' / '+bytes(device.memoryTotal) : '—'}/>
      {device?.gpus?.length ? device.gpus.map(gpu => <Stat key={gpu.name} label={gpu.name} value={gpu.usage.toFixed(0)+'%'} detail={bytes(gpu.memoryUsed)+' / '+bytes(gpu.memoryTotal)+' VRAM'}/>)
        : <Stat label={t('GPU / VRAM')} value={t('Unavailable')}/>}
    </div></Card>
  </div>;
}
