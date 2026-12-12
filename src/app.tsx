import { useCallback, useEffect, useRef, useState, type ReactNode } from 'react';
import { listen } from '@tauri-apps/api/event';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { AnimatePresence, motion } from 'motion/react';
import { Activity, Captions, CircleHelp, Cpu, Gamepad2, History as HistoryIcon, House, Maximize, Minus, Radio, ScanLine, Settings2, SlidersHorizontal, Video, X } from 'lucide-react';
import { api } from './api';
import { LanguageProvider, useT } from './i18n';
import { CapturePage } from './pages/capture';
import { providerNames } from './pages/cloud';
import { HomePage } from './pages/home';
import { HistoryPage, ProfilesPage } from './pages/library';
import { ModelsPage } from './pages/models';
import { normalizedOverlay } from './display';
import { OverlayPage } from './pages/overlay';
import { LivePage, PerformancePage } from './pages/session';
import { SettingsPage, SetupPage } from './pages/settings';
import { StreamPage } from './pages/stream';
import { UpdateNotice, useUpdates } from './pages/updates';
import { sourceKey, type CaptionPosition, type History, type Live, type Model, type ModelProgress, type Page, type Profile, type Settings, type Target } from './types';
import { Button } from './ui';

const nav = [
  ['dashboard','Home',House],['profiles','Game Profiles',Gamepad2],
  ['live','Live Translation',Radio],['capture','Capture & OCR',ScanLine],
  ['overlay','Overlay Studio',SlidersHorizontal],['stream','Stream / OBS',Video],['models','AI Models',Cpu],
  ['history','Translation History',HistoryIcon],['performance','Performance',Activity],
  ['settings','Settings',Settings2],['setup','Setup',CircleHelp],
] as const;
const message = (error: unknown) => error instanceof Error ? error.message : String(error);

export function App() {
  const [settings,setSettings]=useState<Settings>();
  const [error,setError]=useState('');
  useEffect(() => {api.settings().then(setSettings).catch(error => setError(message(error)));},[]);
  if (!settings) return <div className="boot"><span className="brand-mark"><Captions size={22}/></span><strong>LinguaPlay</strong>{error ? <p className="warning">{error}</p> : <div className="skeleton"/>}</div>;
  return <Workspace initial={settings}/>;
}

function Workspace({ initial }: {initial: Settings}) {
  const [settings,setSettings]=useState(initial);
  return <LanguageProvider value={settings.locale}><Shell settings={settings} setSettings={setSettings}/></LanguageProvider>;
}

function Shell({settings,setSettings}: {settings:Settings;setSettings:React.Dispatch<React.SetStateAction<Settings>>}) {
  const t=useT();
  const [page,setPage]=useState<Page>('dashboard');
  const [live,setLive]=useState<Live>();
  const [preview,setPreview]=useState<string|null>(null);
  const [models,setModels]=useState<Model[]>([]);
  const [online,setOnline]=useState<boolean>();
  const [ollamaInstalled,setOllamaInstalled]=useState<boolean>();
  const [modelError,setModelError]=useState('');
  const local=settings.cloud.provider==='ollama';
  const cloudScope=JSON.stringify([settings.cloud.provider,settings.cloud.baseUrl]);
  const [cloudKey,setCloudKey]=useState<{scope:string;exists:boolean}>();
  const cloudKeyRequest=useRef(0);
  const keySaved=cloudKey?.scope===cloudScope&&cloudKey.exists;
  const [profiles,setProfiles]=useState<Profile[]>([]);
  const profile=profiles.find(item=>item.id===settings.activeProfileId);
  const [targets,setTargets]=useState<Target[]>([]);
  const [refreshingTargets,setRefreshingTargets]=useState(false);
  const targetRequest=useRef(false);
  const sourceName=targets.find(target=>sourceKey(target.source)===sourceKey(settings.source))?.name ?? '';
  const [version,setVersion]=useState(0);
  const [busy,setBusy]=useState(false);
  const ollamaStarting=useRef(false);
  const [installingOllama,setInstallingOllama]=useState(false);
  const [ollamaInstallProgress,setOllamaInstallProgress]=useState<{stage:'downloading'|'installing'|'starting';downloaded:number;total:number|null}>();
  const [pulling,setPulling]=useState('');
  const [progress,setProgress]=useState<ModelProgress>();
  const [toast,setToast]=useState('');
  const toastTimer=useRef<number|undefined>(undefined);
  const modelRequest=useRef(0);
  const draft=useRef(settings);
  const saved=useRef(settings);
  const saving=useRef<Promise<void>|undefined>(undefined);
  const [saveState,setSaveState]=useState<'saved'|'saving'|'error'|'warning'>('saved');
  const [saveDetails,setSaveDetails]=useState('');
  const running=!!live && live.stage!=='stopped';
  const notify=useCallback((error:unknown)=>{
    clearTimeout(toastTimer.current);
    setToast(message(error));
    toastTimer.current=window.setTimeout(()=>setToast(''),6500);
  },[]);
  const updateSettings=useCallback((next:Settings)=>{
    draft.current=next;
    setSettings(next);
  },[setSettings]);
  const change=(delta:Partial<Settings>)=>updateSettings({...draft.current,...delta});

  const flushSettings=useCallback(()=>{
    if (saving.current) return saving.current;
    if (draft.current===saved.current) return Promise.resolve();
    const task=(async ()=>{
      try {
        while (draft.current!==saved.current) {
          const next=draft.current;
          setSaveState('saving');
          try {
            const warnings=await api.save(next);
            saved.current=next;
            setSaveDetails(warnings.join('\n'));
            setSaveState(warnings.length?'warning':'saved');
          } catch (error) {
            if (draft.current!==next) continue;
            setSaveState('error');
            setSaveDetails(message(error));
            throw error;
          }
        }
      } finally { saving.current=undefined; }
    })();
    saving.current=task;
    return task;
  },[]);
  useEffect(()=>{
    if (settings===saved.current) return;
    const timer=window.setTimeout(()=>void flushSettings().catch(()=>{}),160);
    return ()=>clearTimeout(timer);
  },[settings,flushSettings]);
  const updates=useUpdates(settings.autoCheckUpdates,flushSettings);

  const refreshModels=useCallback(async ()=>{
    if (ollamaStarting.current) return;
    const request=++modelRequest.current;
    try {
      const found=await api.models(settings.endpoint);
      if (modelRequest.current===request) {setModels(found);setOnline(true);setModelError('');}
    } catch (error) {
      if (modelRequest.current===request) {setModels([]);setOnline(false);setModelError(message(error));}
    }
  },[settings.endpoint]);
  const refreshOllamaInstalled=useCallback(async ()=>{
    try {setOllamaInstalled(await api.ollamaInstalled());} catch {setOllamaInstalled(false);}
  },[]);
  const refreshCloudKey=useCallback(async ()=>{
    const request=++cloudKeyRequest.current;
    const options=draft.current.cloud;
    if (options.provider==='ollama') return;
    const scope=JSON.stringify([options.provider,options.baseUrl]);
    let exists=false;
    try {exists=await api.cloudKeyStatus(options);} catch {}
    if (request===cloudKeyRequest.current&&scope===JSON.stringify([draft.current.cloud.provider,draft.current.cloud.baseUrl])) setCloudKey({scope,exists});
  },[]);
  useEffect(()=>{void refreshCloudKey();},[cloudScope,refreshCloudKey]);
  const installOllama=async ()=>{
    if (ollamaStarting.current) return;
    const endpoint=draft.current.endpoint;
    const request=++modelRequest.current;
    ollamaStarting.current=true;
    setInstallingOllama(true);
    setOllamaInstallProgress(undefined);
    try {
      const found=await api.installOllama(endpoint,setOllamaInstallProgress);
      if (draft.current.endpoint===endpoint&&modelRequest.current===request) {
        setModels(found);setOnline(true);setModelError('');
      }
      await refreshOllamaInstalled();
    } catch (error) {
      if (draft.current.endpoint===endpoint) notify(t(message(error)));
    } finally {
      ollamaStarting.current=false;
      setInstallingOllama(false);
      setOllamaInstallProgress(undefined);
    }
  };
  const refreshProfiles=useCallback(async ()=>{
    try {setProfiles(await api.profiles());} catch (error) {notify(error);}
  },[notify]);
  const refreshTargets=useCallback(async (manual=false)=>{
    if (targetRequest.current) return;
    targetRequest.current=true;
    if (manual) setRefreshingTargets(true);
    try {setTargets(await api.targets());}
    catch (error) {if (manual) notify(error);}
    finally {targetRequest.current=false;if (manual) setRefreshingTargets(false);}
  },[notify]);
  useEffect(()=>{
    if (!local) return;
    void refreshOllamaInstalled();
    const initialDelay=setTimeout(()=>void refreshModels(),350);
    const interval=setInterval(refreshModels,6000);
    return () => {clearTimeout(initialDelay);clearInterval(interval);modelRequest.current++;};
  },[local,refreshModels,refreshOllamaInstalled]);
  useEffect(()=>{if (page==='dashboard'||page==='profiles') void refreshProfiles();},[page,refreshProfiles]);
  useEffect(()=>{
    void refreshTargets();
    if (page!=='dashboard') return;
    const timer=window.setInterval(()=>void refreshTargets(),3000);
    return ()=>clearInterval(timer);
  },[page,settings.source,refreshTargets]);
  useEffect(()=>{
    const subs=[
      listen<Live>('live',({payload})=>setLive(payload)),
      listen<string|null>('preview',({payload})=>setPreview(payload)),
      listen<History>('translation-recorded',()=>setVersion(value=>value+1)),
      listen<ModelProgress>('model-progress',({payload})=>setProgress(payload)),
      listen<string>('notice',({payload})=>notify(payload)),
      listen<Page>('navigate',({payload})=>setPage(payload)),
      listen<CaptionPosition>('overlay-position',({payload})=>updateSettings({...draft.current,overlay:{...draft.current.overlay,position:payload}})),
      listen('flush-settings',()=>void flushSettings().catch(()=>{}).then(()=>api.closeSettingsSaved()).catch(notify)),
    ];
    return ()=>{for (const sub of subs) void sub.then(remove=>remove());};
  },[notify,updateSettings,flushSettings]);
  useEffect(()=>{
    if (page!=='live') {setPreview(null); return;}
    void api.livePreview(true).catch(notify);
    return ()=>{void api.livePreview(false).catch(notify);};
  },[page,notify]);
  useEffect(()=>{document.documentElement.lang=settings.locale;},[settings.locale]);
  const appliedStyle=useRef(settings.overlay);
  useEffect(()=>{
    if (settings.overlay===appliedStyle.current) return;
    appliedStyle.current=settings.overlay;
    if (!running) return;
    const timer=setTimeout(()=>void api.applyOverlay(normalizedOverlay(settings.overlay)).catch(notify),100);
    return ()=>clearTimeout(timer);
  },[running,settings.overlay,notify]);

  const start=async ()=>{
    setBusy(true);
    try {await flushSettings(); await api.start(draft.current,profile?.name || sourceName);}
    catch (error) {notify(error);}
    finally {setBusy(false);}
  };
  const control=async (action:string)=>{
    if (action==='stop') setBusy(true);
    try {await api.control(action);}
    catch (error) {notify(error);}
    finally {if (action==='stop') setBusy(false);}
  };
  const activate=async (selected:Profile)=>{
    if (selected.id===draft.current.activeProfileId) {setPage('dashboard');return;}
    try {await flushSettings();} catch (error) {notify(error);return;}
    let next={...selected.settings,locale:settings.locale,theme:settings.theme,hotkeys:settings.hotkeys,minimizeToTray:settings.minimizeToTray,launchAtSignIn:settings.launchAtSignIn,onboarded:settings.onboarded,shareOverlay:settings.shareOverlay,autoCheckUpdates:settings.autoCheckUpdates,activeProfileId:selected.id};
    if (selected.executable) {
      try {
        const list=await api.targets();
        const executable=selected.executable.toLowerCase();
        const target=list.find(item=> item.source.kind==='window' && item.executable && (
          item.executable.toLowerCase()===executable || item.executable.split(/[\\/]/).pop()?.toLowerCase()===executable));
        next={...next,source:target?.source ?? (next.source?.kind==='monitor' ? next.source : null)};
      } catch (error) {notify(error);return;}
    }
    updateSettings(next);
    try {await flushSettings();} catch (error) {notify(error);return;}
    setPage('dashboard');
  };
  const pull=async (model:string)=>{
    setPulling(model);
    setProgress(undefined);
    try {await api.pull(settings.endpoint,model);await refreshModels();notify(t('Model installed'));}
    catch (error) {notify(error);}
    finally {setPulling('');}
  };
  const finish=async (launch:boolean)=>{
    const next={...settings,onboarded:true};
    try {
      updateSettings(next);
      await flushSettings();
      setPage(launch?'live':'dashboard');
      if (launch) await start();
    } catch (error) {notify(error);}
  };
  const edits={settings,change,notify};
  const session={live,running,busy,start:()=>void start(),control:(action:string)=>void control(action)};
  const installed=models.some(model=>model.name===settings.model);
  const onlineReady=keySaved&&!!settings.cloud.model.trim();
  const modelPage=<ModelsPage {...edits} models={models} online={online} error={modelError} refresh={refreshModels} pulling={pulling} progress={progress} pull={pull} running={running} keySaved={keySaved} refreshCloudKey={refreshCloudKey}/>;
  const capturePage=<CapturePage {...edits}/>;
  const overlayPage=<OverlayPage {...edits} running={running} translation={live?{source:live.clean,text:live.translated}:undefined}/>;
  const contents: Record<Page, ReactNode> = {
    dashboard:<HomePage {...edits} {...session} targets={targets} refreshingTargets={refreshingTargets} refreshTargets={()=>void refreshTargets(true)} models={models} online={online} ollamaInstalled={ollamaInstalled} keySaved={keySaved} installingOllama={installingOllama} ollamaInstallProgress={ollamaInstallProgress} installOllama={()=>void installOllama()} navigate={setPage}/>,
    profiles:<ProfilesPage {...edits} profiles={profiles} refresh={refreshProfiles} activate={item=>void activate(item)}/>,
    live:<LivePage {...session} preview={preview}/>, capture:capturePage, overlay:overlayPage, stream:<StreamPage {...edits} targets={targets}/>, models:modelPage,
    history:<HistoryPage version={version} notify={notify}/>, performance:<PerformancePage live={live} notify={notify}/>,
    settings:<SettingsPage {...edits} updates={updates}/>,
    setup:<SetupPage models={modelPage} capture={capturePage} overlay={overlayPage} finish={launch=>void finish(launch)} notify={notify} ready={!!settings.source && (local ? !!online&&installed : onlineReady) && !running}/>,
  };

  return <div className={'workspace ' + settings.theme}>
    <div className="titlebar">
      <div data-tauri-drag-region className="titlebar-drag"><span className="brand-mark"><Captions size={16}/></span><strong>LinguaPlay</strong><span className="title-separator"/><span>{t(local?'Local subtitle translation':'Online translation')}</span></div>
      <button aria-label={t('Minimize')} onClick={()=>getCurrentWindow().minimize().catch(notify)}><Minus size={17}/></button>
      <button aria-label={t('Maximize or restore')} onClick={()=>getCurrentWindow().toggleMaximize().catch(notify)}><Maximize size={14}/></button>
      <button className="close-button" aria-label={t('Close')} onClick={()=>getCurrentWindow().close().catch(notify)}><X size={17}/></button>
    </div>
    <div className="shell">
      <aside className="sidebar">
        <div className="navigation">
          <span className="nav-label">{t('Workspace')}</span>
          {nav.map(([id,label,Icon],index)=><div key={id}>
            {index===9 && <span className="nav-label second">{t('Preferences')}</span>}
            <button aria-current={page===id?'page':undefined} className={page===id?'selected':''} onClick={()=>setPage(id)}><Icon size={17}/><span>{t(label)}</span></button>
          </div>)}
        </div>
        <div className="sidebar-footer"><span className="tile-icon"><Cpu size={16}/></span><div><strong>{local?'Ollama':t(providerNames[settings.cloud.provider])}</strong><small>{t(local?(online===undefined?'Checking…':online?'Connected':'Offline'):(keySaved?'API key saved':'API key missing'))}</small></div><i className={(local?online:keySaved)?'online':''}/></div>
      </aside>
      <main className="main">
        <header className="page-head"><h1>{t(nav.find(entry=>entry[0]===page)?.[1] ?? 'Home')}</h1>
          <span className={'settings-status '+saveState} role="status" title={saveDetails || undefined}>{t(saveState==='saving'?'Saving…':saveState==='error'?'Settings could not be saved':saveState==='warning'?'Settings saved with shortcut warnings':'Settings saved')}</span>
        </header>
        <motion.div key={page} initial={{opacity:0,y:5}} animate={{opacity:1,y:0}} transition={{duration:.15}} className="page-body stack">
          {page!=='settings'&&<UpdateNotice updates={updates}/>}
          {contents[page]}
        </motion.div>
      </main>
    </div>
    <AnimatePresence>{toast && <motion.div role="status" className="toast" initial={{opacity:0,y:8}} animate={{opacity:1,y:0}} exit={{opacity:0,y:8}}>
      <span>{toast}</span><Button compact variant="ghost" aria-label={t('Close')} onClick={()=>setToast('')}><X size={16}/></Button>
    </motion.div>}</AnimatePresence>
  </div>;
}
