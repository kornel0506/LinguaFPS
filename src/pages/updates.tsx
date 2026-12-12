import { useCallback, useEffect, useRef, useState } from 'react';
import { Download, RefreshCw, X } from 'lucide-react';
import { api } from '../api';
import { useT } from '../i18n';
import type { AppUpdate, UpdateProgress, UpdateStatus } from '../types';
import { Button, Card, Check } from '../ui';

type Phase = 'idle'|'checking'|'downloading'|'installing';

export function useUpdates(automatic:boolean, save:()=>Promise<void>) {
  const [status,setStatus]=useState<UpdateStatus>();
  const [available,setAvailable]=useState<AppUpdate|null>(null);
  const [dismissed,setDismissed]=useState('');
  const [phase,setPhase]=useState<Phase>('idle');
  const [message,setMessage]=useState('');
  const [error,setError]=useState('');
  const [progress,setProgress]=useState<UpdateProgress>();
  const busy=useRef(false);
  useEffect(()=>{
    void api.updateStatus().then(setStatus).catch(()=>setError('Could not read the app version.'));
  },[]);
  const check=useCallback(async (manual:boolean)=>{
    if (!status?.configured||busy.current) return;
    busy.current=true;
    setPhase('checking');
    if (manual) {
      setMessage('');
      setError('');
    }
    try {
      const release=await api.checkUpdate();
      setAvailable(release);
      if (release) setMessage('');
      if (manual) {
        setDismissed('');
        if (!release) setMessage('You have the latest version.');
      }
    } catch (reason) {
      if (manual) setError(String(reason));
    } finally {
      busy.current=false;
      setPhase('idle');
    }
  },[status?.configured]);
  useEffect(()=>{
    if (!automatic||!status?.configured) return;
    const startup=window.setTimeout(()=>void check(false),1500);
    const interval=window.setInterval(()=>void check(false),4*60*60*1000);
    return ()=>{clearTimeout(startup);clearInterval(interval);};
  },[automatic,status?.configured,check]);
  const install=async ()=>{
    if (!available||busy.current) return;
    busy.current=true;
    setError('');
    setProgress(undefined);
    setPhase('downloading');
    try {
      await api.downloadUpdate(available.version,setProgress);
      setPhase('installing');
      await save();
      await api.installUpdate(available.version);
    } catch (reason) {
      setError(String(reason));
    } finally {
      busy.current=false;
      setPhase('idle');
    }
  };
  return {status,available,phase,message,error,progress,check,install,
    showNotice:!!available&&available.version!==dismissed,
    dismiss:()=>setDismissed(available?.version??'')};
}

export type UpdatesState = ReturnType<typeof useUpdates>;

function UpdateRelease({updates}:{updates:UpdatesState}) {
  const t=useT();
  const {available,phase,progress,error}=updates;
  if (!available) return null;
  return <>
    <p className="update-version"><strong>{t('Available version')} {available.version}</strong></p>
    <p className="update-notes">{available.notes.trim()||t('No release notes were provided.')}</p>
    {phase==='downloading'&&<div className="stack small-gap">
      <small role="status">{t('Downloading update…')}</small>
      <progress aria-label={t('Downloading update…')} max={progress?.total||undefined} value={progress?.total?progress.downloaded:undefined}/>
    </div>}
    {phase==='installing'&&<p className="hint" role="status">{t('Installing and restarting…')}</p>}
    {error&&<p className="warning" role="alert">{t(error)}</p>}
    <div className="toolbar">
      <Button variant="primary" disabled={phase!=='idle'} onClick={()=>void updates.install()}>
        <Download size={15}/>{t('Install and restart')}
      </Button>
    </div>
  </>;
}

export function UpdateNotice({updates}:{updates:UpdatesState}) {
  const t=useT();
  if (!updates.showNotice) return null;
  return <Card className="update-card" title={t('Update available')}
    action={<Button compact variant="ghost" aria-label={t('Dismiss update notification')}
      disabled={updates.phase==='downloading'||updates.phase==='installing'} onClick={updates.dismiss}><X size={15}/></Button>}>
    <UpdateRelease updates={updates}/>
  </Card>;
}

export function UpdateSettings({updates,automatic,change}:{updates:UpdatesState;automatic:boolean;change:(enabled:boolean)=>void}) {
  const t=useT();
  return <Card title={t('App updates')} className="update-card" action={updates.status?.version&&<span className="muted">v{updates.status.version}</span>}>
    <Check value={automatic} change={change} label={t('Automatically check for updates')}/>
    <div className="toolbar">
      <Button compact disabled={!updates.status?.configured||updates.phase!=='idle'} onClick={()=>void updates.check(true)}>
        <RefreshCw size={15}/>{t(updates.phase==='checking'?'Checking…':'Check for updates')}
      </Button>
    </div>
    {updates.status&&!updates.status.configured&&<p className="hint">{t('Updates are not configured for this build.')}</p>}
    {updates.message&&<p className="hint" role="status">{t(updates.message)}</p>}
    {!updates.available&&updates.error&&<p className="warning" role="alert">{t(updates.error)}</p>}
    <UpdateRelease updates={updates}/>
  </Card>;
}
