import { useEffect, useMemo, useState } from 'react';
import { ExternalLink, MonitorPlay, RefreshCw, Square, Video } from 'lucide-react';
import { api } from '../api';
import { useT } from '../i18n';
import type { Settings, StreamSettings as StreamOptions, StreamSettings, Target } from '../types';
import { sourceKey } from '../types';
import { Button, Card, Check, Field } from '../ui';

const defaults: StreamOptions = { enabled:false, source:null, captureRegion:{x:0,y:0,width:1,height:1}, width:1920, height:1080, fps:30, delayMs:1000, quality:72, removal:'smart', audioDelayMs:1000, minimizeOnStart:true };
type Status = {running:boolean;fps:number;targetFps:number;delayMs:number;bufferSeconds:number;processingMs:number;captureCopyMs:number;captureFps:number;resizeMs:number;packMs:number;encodeMs:number;compositeMs:number;transportMs:number;captureToOutputMs:number;frameBytes:number;pixelFormat:string;processedFps:number;droppedFrames:number;width:number;height:number};

export function StreamPage({settings,change,notify,targets}: {settings:Settings;change:(delta:Partial<Settings>)=>void;notify:(error:unknown)=>void;targets:Target[]}) {
  const t=useT();
  const stream=settings.stream||defaults;
  const [status,setStatus]=useState<Status>({running:false,fps:0,targetFps:stream.fps,delayMs:stream.delayMs,bufferSeconds:0,processingMs:0,captureCopyMs:0,captureFps:0,resizeMs:0,packMs:0,encodeMs:0,compositeMs:0,transportMs:0,captureToOutputMs:0,frameBytes:0,pixelFormat:'none',processedFps:0,droppedFrames:0,width:stream.width,height:stream.height});
  const [busy,setBusy]=useState(false);
  const [preview,setPreview]=useState(false);
  const [mode,setMode]=useState<'compose'|'processed'|'pushfps'>('compose');
  const [translationRunning,setTranslationRunning]=useState(false);
  const [url,setUrl]=useState('');
  const source=stream.source??settings.source;
  const sourceId=sourceKey(source);
  const sourceName=targets.find(target=>sourceKey(target.source)===sourceId)?.name||'';
  const outputUrl=useMemo(()=>url?url.replace(/\/$/,'')+'/stream':'',[url]);
  const overlayUrl=url;
  const crop=stream.captureRegion||{x:0,y:0,width:1,height:1};
  const running=mode==='compose'?translationRunning:status.running;
  const update=(delta:Partial<StreamOptions>)=>change({stream:{...stream,...delta}});
  const updateCrop=(key:'x'|'y'|'width'|'height',value:number)=>{const amount=Math.max(0,Math.min(100,value))/100;const next={...crop};if(key==='x')next.x=Math.min(amount,1-next.width);else if(key==='y')next.y=Math.min(amount,1-next.height);else if(key==='width')next.width=Math.max(.005,Math.min(amount,1-next.x));else next.height=Math.max(.005,Math.min(amount,1-next.y));update({captureRegion:next});};
  const refresh=()=>api.streamStatus().then(setStatus).catch(notify);
  const refreshTranslation=()=>api.translationStatus().then(setTranslationRunning).catch(notify);
  useEffect(()=>{void api.obsBrowserSourceUrl().then(setUrl).catch(notify);void refresh();void refreshTranslation();const timer=window.setInterval(()=>{void refresh();void refreshTranslation();},1000);return()=>window.clearInterval(timer);},[]);
  const start=async()=>{setBusy(true);try{const next={...settings,stream:{...stream,enabled:true,source}};change({stream:next.stream});await api.startStream(next);await refresh();}catch(error){notify(error);}finally{setBusy(false);}};
  const startPushfps=async()=>{if(!source)return;setBusy(true);const next={...settings,source,stream:{...stream,enabled:true,source}};try{change({source,stream:next.stream});if(translationRunning){await api.control('stop');setTranslationRunning(false);}await api.startPushfpsStream(next);setTranslationRunning(true);await refresh();}catch(error){notify(error);await api.stopStream().catch(()=>{});await api.control('stop').catch(()=>{});setTranslationRunning(false);await refresh();}finally{setBusy(false);}};
  const startCompose=async()=>{if(!source)return;setBusy(true);try{if(status.running){await api.stopStream();update({enabled:false});}const next={...settings,source,shareOverlay:true,stream:{...stream,source,enabled:false}};change({source,shareOverlay:true,stream:next.stream});await api.start(next,sourceName||'OBS Stream');setTranslationRunning(true);}catch(error){notify(error);await refreshTranslation();}finally{setBusy(false);}};
  const stop=async()=>{setBusy(true);try{if(mode==='compose'){await api.control('stop');setTranslationRunning(false);}else{await api.stopStream();update({enabled:false});if(mode==='pushfps'){await api.control('stop');setTranslationRunning(false);}await refresh();}}catch(error){notify(error);}finally{setBusy(false);}};
  return <div className="stream-page stack">
    <div className="columns two">
      <Card title={t('Stream / OBS')} action={<span className={'stream-indicator '+(running?'online':'')}>{running?'● '+t('Running'):'● '+t('Stopped')}</span>}>
        <div className="stack small-gap">
          <Field label={t('Output mode')}><select value={mode} disabled={running||busy} onChange={event=>setMode(event.target.value as typeof mode)}><option value="compose">{t('OBS direct capture (smoothest)')}</option><option value="processed">{t('Processed full-frame OBS output')}</option><option value="pushfps">{t('PushFPS direct output (OBS-free)')}</option></select></Field>
          <Field label={t('Video input')}>
            <select value={sourceId} disabled={running} onChange={event=>update({source:targets.find(target=>sourceKey(target.source)===event.target.value)?.source||null})}>
              <option value="">{t('Choose a game, window, or display')}</option>
              {targets.map(target=><option key={sourceKey(target.source)} value={sourceKey(target.source)}>{target.name}</option>)}
            </select>
          </Field>
          {mode!=='compose'&&<details className="stream-notes"><summary>{t('Advanced capture area')}</summary><p>{t('Set the video crop as percentages of the selected window or display.')}</p><div className="columns two">
            <Field label={t('Left (%)')}><input type="number" min={0} max={100} step={1} value={Math.round(crop.x*100)} disabled={status.running} onChange={event=>updateCrop('x',Number(event.target.value)||0)}/></Field>
            <Field label={t('Top (%)')}><input type="number" min={0} max={100} step={1} value={Math.round(crop.y*100)} disabled={status.running} onChange={event=>updateCrop('y',Number(event.target.value)||0)}/></Field>
            <Field label={t('Width (%)')}><input type="number" min={1} max={100} step={1} value={Math.round(crop.width*100)} disabled={status.running} onChange={event=>updateCrop('width',Number(event.target.value)||1)}/></Field>
            <Field label={t('Height (%)')}><input type="number" min={1} max={100} step={1} value={Math.round(crop.height*100)} disabled={status.running} onChange={event=>updateCrop('height',Number(event.target.value)||1)}/></Field>
          </div></details>}
          {mode!=='compose'&&<><div className="columns two">
            <Field label={t('Output resolution')}><select value={`${stream.width}x${stream.height}`} disabled={status.running} onChange={event=>{const [w,h]=event.target.value.split('x').map(Number);update({width:w as StreamSettings['width'],height:h as StreamSettings['height']});}}><option value="1280x720">1280 × 720</option><option value="1920x1080">1920 × 1080</option><option value="2560x1440">2560 × 1440</option></select></Field>
            <Field label={t('Frame rate')}><select value={stream.fps} disabled={status.running} onChange={event=>update({fps:Number(event.target.value) as 30|60})}><option value={30}>30 FPS</option><option value={60}>60 FPS</option></select></Field>
          </div>
          {mode==='pushfps'&&<Check label={t('Minimize LinguaPlay when PushFPS starts')} value={stream.minimizeOnStart} change={value=>update({minimizeOnStart:value})}/>}
          {mode==='processed'&&<Field label={`${t('Stream delay')} · ${(stream.delayMs/1000).toFixed(1)} s`}><input type="range" min={0} max={15000} step={250} value={stream.delayMs} disabled={status.running} onChange={event=>update({delayMs:Number(event.target.value)})}/></Field>}
          <div className="columns two">
            <Field label={t('Original subtitle removal')}><select value={stream.removal} disabled={status.running} onChange={event=>update({removal:event.target.value as StreamSettings['removal']})}><option value="smart">{t('Smart cover / reconstruction')}</option><option value="blur">{t('Blur')}</option><option value="solid">{t('Solid dark cover')}</option><option value="keep">{t('Keep original')}</option><option value="reconstruct">{t('Reconstruction')}</option></select></Field>
            {mode==='processed'&&<Field label={`${t('JPEG quality (compressed only)')} · ${stream.quality}`}><input type="range" min={40} max={95} step={1} value={stream.quality} disabled={status.running} onChange={event=>update({quality:Number(event.target.value)})}/></Field>}
          </div>
          {mode==='processed'&&<Field label={`${t('Game audio sync')} · ${stream.audioDelayMs} ms`}><input type="range" min={0} max={15000} step={50} value={stream.audioDelayMs} disabled={status.running} onChange={event=>update({audioDelayMs:Number(event.target.value)})}/></Field>}</>}
          <div className="button-row">
            {!running?<Button disabled={busy||!source} onClick={()=>void (mode==='compose'?startCompose():mode==='pushfps'?startPushfps():start())}><Video size={15}/>{busy?t('Starting…'):t(mode==='compose'?'Start smooth OBS mode':mode==='pushfps'?'Start PushFPS video translation':'Start stream output')}</Button>:<Button disabled={busy} onClick={()=>void stop()}><Square size={14}/>{busy?t('Stopping…'):t('Stop stream output')}</Button>}
            {mode!=='compose'&&<Button compact disabled={busy} onClick={()=>void refresh()}><RefreshCw size={14}/></Button>}
          </div>
          <p className="hint">{mode==='compose'?t('OBS captures the game or Chrome window directly at the OBS canvas frame rate. LinguaPlay only adds the transparent subtitle and cover layer; this avoids copying and encoding every video frame.'):mode==='pushfps'?t('LinguaPlay captures the selected WGC source, composites the latest translated caption, and sends RGBA frames to PushFPS through Windows shared memory. OCR and translation run asynchronously.'):t('Use the same game or window as live translation so the translated subtitles line up with the video.')}{!source&&' '+t('Choose a video input to start.')}</p>
        </div>
      </Card>
      <Card title={t('Output health')}>
        {mode==='compose'?<div className="hint stream-notes"><p>{t('The game video stays in OBS. Add Window Capture for the selected game or Chrome window, then add a Browser Source above it with this transparent overlay URL.')}</p><p>{t('Set the OBS canvas and output to 30 or 60 FPS in OBS Video settings. This path does not use LinguaPlay video delay; use the OBS audio/video synchronization controls if needed.')}</p><div className="stream-url"><input readOnly value={overlayUrl} onFocus={event=>event.currentTarget.select()}/><Button compact onClick={()=>{void navigator.clipboard?.writeText(overlayUrl).catch(notify);}}>{t('Copy overlay URL')}</Button></div></div>:<><div className="stream-stats">
          <div><span>{t('Fresh frames sent')}</span><strong>{status.fps.toFixed(0)} FPS</strong></div>
          <div><span>{t('Processing time')}</span><strong>{status.processingMs.toFixed(0)} ms</strong></div>
          {mode==='pushfps'&&<><div><span>{t('Caption composition')}</span><strong>{status.compositeMs.toFixed(1)} ms</strong></div><div><span>{t('Shared memory copy')}</span><strong>{status.transportMs.toFixed(1)} ms</strong></div><div><span>{t('Capture to PushFPS')}</span><strong>{status.captureToOutputMs.toFixed(1)} ms</strong></div></>}
          <div><span>{t('CPU capture copy')}</span><strong>{status.captureCopyMs.toFixed(1)} ms</strong></div>
          <div><span>{t('Captured source frames')}</span><strong>{status.captureFps.toFixed(0)} FPS</strong></div>
          <div><span>{t('Resize / output preparation')}</span><strong>{(status.resizeMs+status.packMs+status.encodeMs).toFixed(1)} ms</strong></div>
          <div><span>{t('Processed input')}</span><strong>{status.processedFps.toFixed(0)} FPS</strong></div>
          <div><span>{t('Average frame size')}</span><strong>{(status.frameBytes/1024).toFixed(0)} KB</strong></div>
          <div><span>{t('Frame transport')}</span><strong>{t(status.pixelFormat==='rgba'?'Uncompressed RGBA':status.pixelFormat==='jpeg'?'JPEG compressed':'Waiting')}</strong></div>
          <div><span>{t('Delay buffer')}</span><strong>{status.bufferSeconds.toFixed(1)} s</strong></div>
          <div><span>{t('Dropped frames')}</span><strong>{status.droppedFrames}</strong></div>
        </div>
        <div className="hint stream-notes">
          {mode==='pushfps'?<><p>{t('The frame rate above measures new WGC frames sent into PushFPS. PushFPS performs frame generation and upscaling after this input.')}</p>{status.running&&status.targetFps>0&&status.captureFps>0&&status.captureFps<Math.max(10,status.targetFps*0.5)&&<p className="warning">{t('The captured source is below half the target FPS. Keep the game or video visible; Windows may throttle an obscured or background window.')}</p>}<p>{t('In PushFPS, choose Frame Input channel linguaplay, or launch PushFPS.exe with frameinput:linguaplay. This direct mode does not use OBS.')}</p><p>{t('If PushFPS causes system stutter or a driver reset, stop it and start with 1440p or 4K output, 2× frame generation, and experimental VFG or AI enhancement disabled. 7K and 4× can overload the GPU.')}</p><p>{t('Subtitles are composited before PushFPS frame generation. The Frame Input API has no post-generation composition stage, so generated frames may distort subtitle glyphs.')}</p></>:<><p>{t('The frame rate above counts new captured frames delivered to this page, not OBS scene FPS. OBS renders the browser source at its configured output rate and holds the last image between updates.')}</p>
          <p>{t('Uncompressed RGBA is selected automatically when its bounded delay buffer fits in memory. At 1440p60 this needs a short delay; longer buffers switch to JPEG and cost more CPU.')}</p>
          <p>{t('OBS → Add → Browser. Name the source LinguaPlay Stream Output, paste this URL, set its size to the selected output resolution, and fit it to the canvas.')}</p>
          <div className="stream-url"><input readOnly value={outputUrl} onFocus={event=>event.currentTarget.select()}/><Button compact onClick={()=>{void navigator.clipboard?.writeText(outputUrl).catch(notify);}}>{t('Copy URL')}</Button></div>
      <p>{t('This build outputs through an OBS Browser Source. Spout2 GPU sharing is not enabled. For PushFPS output, use its OBS source with the LinguaPlay Browser Source layered above it.')}</p>
      <p>{t('The in-app preview is off while streaming so it does not decode and draw every frame a second time. Enable it only when you need to inspect the output.')}</p>
          <p>{t('For sound, set the game-audio source sync offset in OBS Advanced Audio Properties to the shown delay. Leave microphone and webcam sync unchanged.')}</p>
      <p>{t('For post-generation subtitles, add the PushFPS OBS source first and the LinguaPlay transparent Browser Source above it. Do not capture the processed PushFPS output again as the LinguaPlay input, or a feedback loop may occur.')}</p>
          <div className="stream-links"><a href="https://github.com/DosukaSOL/PushFPS/releases" target="_blank" rel="noreferrer">{t('PushFPS OBS plugin')} <ExternalLink size={12}/></a></div></>}
        </div></>}
      </Card>
    </div>
    {mode!=='compose'?<Card title={t(mode==='pushfps'?'PushFPS output preview':'Processed output preview')} action={<div className="button-row"><span className="muted">{sourceName}</span>{status.running&&<Button compact onClick={()=>setPreview(value=>!value)}><MonitorPlay size={14}/>{t(preview?'Hide preview':'Show preview')}</Button>}</div>}>
      <div className="stream-preview">{status.running&&preview?<iframe title={t('Processed output preview')} src={outputUrl} allow="autoplay"/>:<div><MonitorPlay size={24}/><span>{t(status.running?'Preview is paused to preserve output FPS.':'Start stream output to preview the processed video.')}</span></div>}</div>
    </Card>:<Card title={t('OBS composition setup')} action={<span className="muted">{sourceName}</span>}><p className="hint">{t('In OBS, put Window Capture first and this Browser Source above it. Set the Browser Source size to your OBS base canvas resolution and apply the same Fit to Screen transform to both. The Window Capture supplies the full-rate video; LinguaPlay refreshes only subtitle pixels.')}</p></Card>}
  </div>;
}
