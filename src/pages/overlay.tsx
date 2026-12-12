import { useEffect, useRef, useState, type PointerEvent } from 'react';
import { Play, RotateCcw, Move, ArrowRightToLine, Camera, Sparkles } from 'lucide-react';
import { api, download } from '../api';
import { useT } from '../i18n';
import { CaptionView, normalizedOverlay, overlayPosition, overlayRemoval, presentationDefaults } from '../display';
import { milliseconds, type Caption, type Overlay, type Preset, type StudioPreview } from '../types';
import { Button, Card, Check, Empty, Field } from '../ui';
import type { EditProps } from './capture';
import { OverlaySettings } from './overlay-settings';
import { OverlayPicker } from './overlay-picker';

const classic:Overlay={
  presentation:presentationDefaults,x:.15,y:.80,width:.70,font:'Segoe UI',size:26,weight:650,color:'#ffffff',
  background:'#10101a',opacity:.82,radius:12,padding:10,outline:false,shadow:true,
  alignment:'center',spacing:1.25,lines:3,durationMs:5200,fadeMs:70,mode:'floating',
};
const presets:Record<string,Overlay>={
  Classic:classic,Compact:{...classic,presentation:{...presentationDefaults,styleMode:'manual'},size:20,padding:7,opacity:.72,width:.62,x:.19},
  Cinema:{...classic,presentation:{...presentationDefaults,styleMode:'manual'},font:'Georgia',size:32,weight:500,outline:true,opacity:0,spacing:1.4},
};
type Props=EditProps&{running:boolean;translation?:{source:string;text:string}};

export function OverlayPage({settings,change,notify,running,translation}:Props) {
  const t=useT();
  const style=normalizedOverlay(settings.overlay);
  const position=overlayPosition(style);
  const removal=overlayRemoval(style);
  const matchingStyle=style.presentation.styleMode==='automatic'||style.presentation.styleMode==='hybrid';
  const [demo,setDemo]=useState(true);
  const [continuous,setContinuous]=useState(false);
  const [captureVersion,setCaptureVersion]=useState(0);
  const [compare,setCompare]=useState(false);
  const [compareStyle,setCompareStyle]=useState(false);
  const [result,setResult]=useState<StudioPreview>();
  const [warning,setWarning]=useState('');
  const [translated,setTranslated]=useState<{source:string;text:string}>();
  const [translating,setTranslating]=useState(false);
  const [saved,setSaved]=useState<Preset[]>([]);
  const [presetName,setPresetName]=useState('');
  const input=useRef<HTMLInputElement>(null);
  const scene=useRef<HTMLDivElement>(null);
  const lastVersion=useRef(-1);
  const initial=useRef<{x:number;y:number;style:Overlay;resize:boolean}|undefined>(undefined);
  const update=(delta:Partial<Overlay>)=>change({overlay:{...style,...delta}});
  const refreshPresets=()=>api.presets().then(setSaved).catch(notify);
  useEffect(()=>{void refreshPresets();},[]);

  useEffect(()=>{
    let next:number|undefined;
    let current=true;
    const run=async ()=>{
      try {
        const refresh=!demo&&(continuous||lastVersion.current!==captureVersion);
        const response=await api.studio(settings,demo,refresh);
        if (!current) return;
        lastVersion.current=captureVersion;
        setResult(response);
        setWarning(response.warning??'');
      } catch(error) {
        if (current) setWarning(error instanceof Error?error.message:String(error));
      } finally {
        if (current&&continuous&&!demo) next=window.setTimeout(run,650);
      }
    };
    next=window.setTimeout(run,120);
    return ()=>{current=false;clearTimeout(next);};
  },[settings,demo,continuous,captureVersion]);

  const begin=(event:PointerEvent<HTMLElement>,resize:boolean)=>{
    event.stopPropagation();
    event.currentTarget.setPointerCapture(event.pointerId);
    initial.current={x:event.clientX,y:event.clientY,style,resize};
  };
  const move=(event:PointerEvent<HTMLElement>)=>{
    const start=initial.current;
    const bounds=scene.current?.getBoundingClientRect();
    if (!start||!bounds) return;
    const dx=(event.clientX-start.x)/bounds.width;
    const dy=(event.clientY-start.y)/bounds.height;
    if (start.resize) update({width:Math.min(1-start.style.x,Math.max(.12,start.style.width+dx))});
    else update({x:Math.max(0,Math.min(1-start.style.width,start.style.x+dx)),y:Math.max(0,Math.min(.92,start.style.y+dy))});
  };
  const stop=()=>{initial.current=undefined;};

  const store=async (next:Overlay,name:string,confirmOverwrite=true)=>{
    if (!name||confirmOverwrite&&saved.some(preset=>preset.name===name)&&!confirm(t('Replace this overlay preset?'))) return;
    try {await api.savePreset({name,style:normalizedOverlay(next)}); await refreshPresets();setPresetName('');}
    catch(error){notify(error);}
  };
  const duplicate=async (preset:Preset)=>{
    let name=(preset.name.slice(0,49)+' (copy)');
    let version=2;
    while (saved.some(existing=>existing.name===name)) name=preset.name.slice(0,46)+' (copy '+(version++)+')';
    await store(preset.style,name,false);
  };
  const rename=async(preset:Preset)=>{
    if (!presetName.trim()) return;
    try {await api.renamePreset(preset.name,presetName.trim());await refreshPresets();setPresetName('');}
    catch(error){notify(error);}
  };
  const remove=async(name:string)=>{
    if (!confirm(t('Delete this overlay preset?'))) return;
    try{await api.deletePreset(name);await refreshPresets();}catch(error){notify(error);}
  };
  const importPreset=async(file?:File)=>{
    if (!file) return;
    try {
      if (file.size>128000) throw new Error('Preset is too large.');
      const parsed=JSON.parse(await file.text()) as Preset;
      if (typeof parsed.name!=='string'||typeof parsed.style!=='object'||!parsed.style) throw new Error('Invalid overlay preset.');
      await store(parsed.style,parsed.name);
    } catch(error){notify(error);}
    finally{if(input.current)input.current.value='';}
  };
  const actualText=result?.caption.source.trim();
  const renderedText=demo?result?.caption.text:
    [translated,translation].find(item=>item?.source.trim()===actualText)?.text;
  const caption:Caption|undefined=result&&{
    ...result.caption,style,text:renderedText||t('Preview translation'),
    visual:result.caption.visual&&{...result.caption.visual,patch:
      overlayRemoval(result.caption.style)===removal?result.caption.visual.patch:null,
      covers:removal==='reconstruct'?result.caption.visual.covers:undefined},
  };
  const translate=async()=>{
    if (!actualText) return;
    setTranslating(true);
    try {
      const result=await api.translation(settings,actualText);
      setTranslated({source:actualText,text:result.text});
    } catch(error){notify(error);}
    finally{setTranslating(false);}
  };
  const movable=position==='floating';
  return <div className="stack">
    <Card title={t('Subtitle appearance')}>
      <OverlayPicker overlay={style} change={overlay=>change({overlay})}/>
    </Card>
    <Card title={t('Overlay preview')} action={<Button variant="primary" disabled={running||!result} onClick={()=>api.testOverlay(settings,demo).catch(notify)}><Play size={16}/>{t('Test overlay')}</Button>}>
      <div className="toolbar">
        <Button variant={demo?'primary':'subtle'} onClick={()=>{if(!demo){setDemo(true);setContinuous(false);setResult(undefined);}}}>{t('Demonstration')}</Button>
        <Button disabled={!settings.source} variant={!demo?'primary':'subtle'} onClick={()=>{setDemo(false);setResult(undefined);setCaptureVersion(n=>n+1);}}>{t('Game capture')}</Button>
        {!demo&&<Button onClick={()=>setCaptureVersion(n=>n+1)}><Camera size={15}/>{t('Capture new frame')}</Button>}
        {!demo&&<Check label={t('Refresh live')} value={continuous} change={setContinuous}/>}
        <Check label={t('Compare original')} value={compare} change={value=>{setCompare(value);if(value)setCompareStyle(false);}}/>
        {matchingStyle&&<Check label={t('Compare classic style')} value={compareStyle}
          change={value=>{setCompareStyle(value);if(value)setCompare(false);}}/>}
      </div>
      {result&&caption ? <div className={compare||compareStyle&&matchingStyle?'studio-compare':''}>
        {(compare||compareStyle&&matchingStyle)&&<div className="studio-frame">
          <img src={result.image} alt={t('Original subtitle')}/>
          <span className="capture-label">{t(compare?'Original subtitle':'Classic white')}</span>
          {!compare&&<CaptionView preview caption={{...caption,style:{...style,presentation:{...style.presentation,styleMode:'classic'}}}}/>}
        </div>}
        <div ref={scene} className="studio-frame">
          <img src={result.image} alt={t(demo?'Demonstration':'Game capture')}/>
          <span className="capture-label">{t(demo?'Demonstration':renderedText?'Game capture':'Game capture · sample translation')}</span>
          <CaptionView caption={caption} preview onPointerDown={e=>{if(movable)begin(e,false);}} onPointerMove={move} onPointerUp={stop}>
            {movable&&<><span className="move-icon"><Move size={13}/></span><button type="button" aria-label={t('Resize caption')} className="resize-caption" onPointerDown={e=>begin(e,true)}><ArrowRightToLine size={13}/></button></>}
          </CaptionView>
        </div>
      </div>:<Empty>{t('Preparing overlay preview…')}</Empty>}
      {!demo&&actualText&&<div className="toolbar"><Button disabled={translating} onClick={()=>void translate()}><Sparkles size={14}/>{t('Translate captured subtitle')}</Button></div>}
      {matchingStyle&&result?.caption.visual?.detected&&<p className="hint">{result.caption.visual.detected.fontConfidence!=null
        ? `${t('Closest installed font')} · ${result.caption.visual.detected.family}`
        : t('Font match uncertain')}
        {' · '}{Math.round(result.caption.visual.detected.size)} px · <span style={{color:result.caption.visual.detected.color}}>{result.caption.visual.detected.color}</span></p>}
      {matchingStyle&&!demo&&result?.caption.visual?.anchor&&!result.caption.visual.detected&&
        <p className="hint">{t('Comparing the style across multiple dialogue lines.')}</p>}
      {result?.effectMs!=null&&<p className="hint">{t('Replacement processing')}: {milliseconds(result.effectMs)}</p>}
      {warning&&<p className="warning">{t(warning)}</p>}
      <p className="warning">{t('Exclusive fullscreen and some protected games may prevent external overlays. Use borderless or windowed mode.')}</p>
    </Card>
    <Card title={t('Presets')} action={<div className="inline">
      <input ref={input} type="file" hidden accept="application/json,.json" onChange={e=>void importPreset(e.target.files?.[0])}/>
      <Button compact onClick={()=>input.current?.click()}>{t('Import')}</Button>
      <Button compact onClick={()=>change({overlay:classic})}><RotateCcw size={14}/>{t('Reset style')}</Button>
    </div>}>
      <div className="toolbar">
        {Object.entries(presets).map(([name,preset])=><Button compact key={name} onClick={()=>change({overlay:preset})}>{t(name)}</Button>)}
        <Button compact onClick={()=>api.globalOverlay().then(overlay=>change({overlay:normalizedOverlay(overlay)})).catch(notify)}>{t('Use global style')}</Button>
        <Button compact onClick={()=>api.saveGlobalOverlay(style).then(()=>notify(t('Global style saved'))).catch(notify)}>{t('Set global style')}</Button>
      </div>
      <div className="form-row">
        <Field label={t('Preset name')}><input maxLength={60} value={presetName} onChange={e=>setPresetName(e.target.value)}/></Field>
        <Button disabled={!presetName.trim()} onClick={()=>void store(style,presetName.trim())}>{t('Save preset')}</Button>
      </div>
      {saved.map(preset=><div className="item-row" key={preset.name}>
        <strong className="grow">{preset.name}</strong>
        <Button compact onClick={()=>change({overlay:normalizedOverlay(preset.style)})}>{t('Apply')}</Button>
        <Button compact onClick={()=>void duplicate(preset)}>{t('Duplicate')}</Button>
        <Button compact disabled={!presetName.trim()} onClick={()=>void rename(preset)}>{t('Rename to preset name')}</Button>
        <Button compact onClick={()=>download('linguaplay-overlay.json',JSON.stringify(preset,null,2),'application/json')}>{t('Export')}</Button>
        <Button compact variant="ghost" onClick={()=>void remove(preset.name)}>{t('Delete')}</Button>
      </div>)}
    </Card>
    <details className="studio-options studio-advanced"><summary>{t('Advanced overlay settings')}</summary>
      <div className="stack"><OverlaySettings style={style} update={update}/></div>
    </details>
  </div>;
}
