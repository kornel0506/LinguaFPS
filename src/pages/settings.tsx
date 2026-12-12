import { useEffect, useState, type ReactNode } from 'react';
import { ArrowLeft, ArrowRight, Captions, Trash2, Play } from 'lucide-react';
import { api } from '../api';
import { useT } from '../i18n';
import type { Diagnostics } from '../types';
import { Button, Card, Check, Field } from '../ui';
import type { EditProps } from './capture';
import { UpdateSettings, type UpdatesState } from './updates';

export function SettingsPage({settings,change,notify,updates}: EditProps & {updates:UpdatesState}) {
  const t=useT();
  const [showDiagnostics,setShowDiagnostics]=useState(false);
  const hotkeys: Record<string,string> = {toggle:'Start / stop',pause:'Pause / resume',overlay:'Toggle overlay',original:'Toggle original',edit:'Open Overlay Studio',manual:'Translate now',open:'Open LinguaPlay',cycle:'Cycle subtitle display modes'};
  const clearCache = async () => {
    if (!confirm(t('Permanently clear the translation cache?'))) return;
    try { await api.clear('cache'); notify(t('Cache cleared')); } catch (error) { notify(error); }
  };
  return <div className="stack">
    <UpdateSettings updates={updates} automatic={settings.autoCheckUpdates}
      change={autoCheckUpdates=>change({autoCheckUpdates})}/>
    <div className="columns two">
      <Card title={t('Interface')}>
        <div className="fields">
          <Field label={t('Interface language')}><select value={settings.locale} onChange={e => change({locale:e.target.value as 'en'|'hu'})}><option value="en">English</option><option value="hu">Magyar</option></select></Field>
          <Field label={t('Theme')}><select value={settings.theme} onChange={e => change({theme:e.target.value as 'dark'|'light'})}><option value="dark">{t('Dark')}</option><option value="light">{t('Light')}</option></select></Field>
        </div>
        <Check label={t('Launch at Windows sign-in')} value={settings.launchAtSignIn} change={launchAtSignIn => change({launchAtSignIn})}/>
        <Check label={t('Close to system tray')} value={settings.minimizeToTray} change={minimizeToTray => change({minimizeToTray})}/>
      </Card>
      <Card title={t('Privacy & storage')}>
        <div className="stack small-gap">
          <Check label={t('Record translation history')} value={settings.recordHistory} change={recordHistory => change({recordHistory})}/>
          <Check label={t('Use translation cache')} value={settings.cacheEnabled} change={cacheEnabled => change({cacheEnabled})}/>
        </div>
        <div className="toolbar"><Button variant="danger" onClick={() => void clearCache()}><Trash2 size={15}/>{t('Clear cache')}</Button></div>
      </Card>
    </div>
    <Card title={t('Global shortcuts')}>
      <p className="hint">{t('Leave a shortcut blank to disable it.')}</p>
      <p className="hint">{t('When stopped, Translate now scans the entire selected window once. During a live session, it requests the current subtitle again.')}</p>
      <div className="fields wide">
        {Object.entries(hotkeys).map(([action,label]) => <Field key={action} label={t(label)}><input value={settings.hotkeys[action] ?? ''} onChange={e => change({hotkeys:{...settings.hotkeys,[action]:e.target.value}})} /></Field>)}
      </div>
    </Card>
    <Card title={t('Performance preset')}>
      <p className="hint">{t('Apply a preset, then restart translation to use it.')}</p>
      <div className="toolbar">
        <Button onClick={() => change({intervalMs:500,stabilityFrames:2,preprocess:{...settings.preprocess,upscale:1}})}>{t('Low resource usage')}</Button>
        <Button onClick={() => change({intervalMs:120,stabilityFrames:1,preprocess:{...settings.preprocess,upscale:2}})}>{t('Balanced')}</Button>
        <Button onClick={() => change({intervalMs:80,stabilityFrames:1,preprocess:{...settings.preprocess,upscale:1}})}>{t('Maximum responsiveness')}</Button>
      </div>
    </Card>
    <Card title={t('Diagnostics')} action={<Button compact onClick={()=>setShowDiagnostics(!showDiagnostics)}>{t(showDiagnostics?'Hide':'Show system diagnostics')}</Button>}>
      {showDiagnostics && <DiagnosticsPanel notify={notify} paths />}
    </Card>
  </div>;
}

function DiagnosticsPanel({notify,paths=false}: {notify:(error:unknown)=>void;paths?:boolean}) {
  const t=useT();
  const [report,setReport]=useState<Diagnostics>();
  useEffect(()=>{api.diagnostics().then(setReport).catch(notify);},[notify]);
  if (!report) return <div className="skeleton" aria-label={t('Checking…')}/>;
  return <div className="diagnostics">
    <div className="detail"><span>{t('Windows version')}</span><strong>{report.windowsVersion ?? t('Unavailable')}</strong></div>
    <div className="detail"><span>Windows Graphics Capture</span><strong>{t(report.captureAvailable?'Available':'Unavailable')} · {report.targetCount} {t('capture sources')}</strong></div>
    <div className="detail"><span>{t('Installed OCR languages')}</span><strong>{report.ocrLanguages.join(', ') || t('Unavailable')}</strong></div>
    {paths && <>
      <div className="detail"><span>{t('App version')}</span><strong>{report.appVersion}</strong></div>
      <div className="detail"><span>{t('Database folder')}</span><code>{report.dataPath}</code></div>
      <div className="detail"><span>{t('Log folder')}</span><code>{report.logPath}</code></div>
    </>}
  </div>;
}

export function SetupPage({models,capture,overlay,finish,ready,notify}: {models:ReactNode;capture:ReactNode;overlay:ReactNode;finish:(start:boolean)=>void;ready:boolean;notify:(error:unknown)=>void}) {
  const t=useT();
  const [step,setStep]=useState(0);
  const steps=['Welcome to LinguaPlay','Connect Ollama and choose a model.','Choose a capture source and check OCR.','Position the translated subtitles.','Ready to translate'];
  return <div className="stack">
    <Card title={t(steps[step])} action={<span className="muted">{step+1} / {steps.length}</span>}>
      {step===0 && <><div className="welcome"><div className="hero-icon"><Captions size={30}/></div><p>{t('Local subtitle translation')}</p></div><DiagnosticsPanel notify={notify}/></>}
      {step===4 && <p className="hint">{t('Use windowed or borderless mode for the overlay.')}</p>}
      <div className="toolbar">
        {step>0 && <Button onClick={() => setStep(step-1)}><ArrowLeft size={15}/>{t('Back')}</Button>}
        {step<4 ? <Button variant="primary" onClick={() => setStep(step+1)}>{t('Continue')}<ArrowRight size={15}/></Button>
          : <><Button variant="primary" disabled={!ready} onClick={() => finish(true)}><Play size={15}/>{t('Start translation')}</Button><Button onClick={() => finish(false)}>{t('Finish setup')}</Button></>}
        {step<4 && <Button variant="ghost" onClick={() => finish(false)}>{t('Skip setup')}</Button>}
      </div>
    </Card>
    {step === 1 && models}
    {step === 2 && capture}
    {step === 3 && overlay}
  </div>;
}
