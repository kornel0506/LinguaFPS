import { useT } from '../i18n';
import { overlayPosition, overlayRemoval } from '../display';
import type { Overlay, Presentation, StyleMatchKey } from '../types';
import { Button, Card, Check, Field, NumberField } from '../ui';
import { captionPositions } from './overlay-picker';

type Props={style:Overlay;update:(delta:Partial<Overlay>)=>void};
const families=['Segoe UI','Arial','Calibri','Tahoma','Georgia','Verdana','Times New Roman','Consolas','Trebuchet MS','Arial Narrow','Impact'];

export function OverlaySettings({style,update}:Props) {
  const t=useT();
  const p=style.presentation;
  const mode=overlayPosition(style);
  const removal=overlayRemoval(style);
  const advanced=removal==='blur'||removal==='reconstruct';
  const matchingStyle=p.styleMode==='automatic'||p.styleMode==='hybrid';
  const patch=(delta:Partial<Presentation>)=>update({presentation:{...p,...delta}});
  const range=(key:keyof Presentation,label:string,min:number,max:number,step=1)=>
    <NumberField key={key} label={t(label)} value={p[key] as number} min={min} max={max} step={step} change={value=>patch({[key]:value})}/>;
  const field=(key:keyof Overlay,label:string,min:number,max:number,step=1)=>
    <NumberField key={key} label={t(label)} value={style[key] as number} min={min} max={max} step={step} change={value=>update({[key]:value})}/>;
  const matching:[StyleMatchKey,string][]=[
    ['family','Font family'],['size','Font size'],['weight','Font weight'],['italic','Italic'],['color','Text color'],
    ['opacity','Text opacity'],['outline','Outline'],['shadow','Shadow'],['spacing','Spacing'],['alignment','Alignment'],['background','Background'],
  ];
  const preset=(refreshMs:number,styleMs:number,quality:number,reconstructionFps:Presentation['reconstructionFps'])=>patch({refreshMs,styleMs,quality,reconstructionFps});
  return <div className="stack">
    <div className="columns two">
      <Card title={t('Positioning')}>
        <div className="fields">
          {mode==='floating'&&<>
            <Check label={t('Follow game window')} value={p.followWindow} change={followWindow=>patch({followWindow})}/>
            {field('x','X',0,.995,.01)}{field('y','Y',0,.995,.01)}
          </>}
          {(mode==='floating'||p.stableLayout)&&field('width','Width',.005,1,.01)}
          {range('offsetX','Horizontal offset',-600,600)}{range('offsetY','Vertical offset',-600,600)}
          <Check label={t('Stable subtitle layout')} value={p.stableLayout} change={stableLayout=>patch({stableLayout})}/>
          {!p.stableLayout&&mode!=='floating'&&range('stabilization','Position stabilization',0,.95,.05)}
          {['above','below'].includes(mode)&&range('gap','Gap from original',0,160)}
        </div>
      </Card>
      <Card title={t('Text fitting')}>
        <div className="fields">
          {!p.stableLayout&&<Field label={t('Fitting strategy')}><select value={p.fit} onChange={e=>patch({fit:e.target.value as Presentation['fit']})}>
            <option value="preserve">{t('Preserve font size')}</option><option value="inside">{t('Fit inside original bounds')}</option>
            <option value="expand">{t('Expand subtitle bounds')}</option><option value="balance">{t('Balance size and bounds')}</option>
          </select></Field>}
          {range('minSize','Minimum font size',10,p.maxSize)}
          {range('maxSize','Maximum font size',p.minSize,110)}
          {range('maxWidth','Maximum width (fraction)',.15,1,.01)}
          {field('lines','Maximum lines',1,10)}
          <Check label={t('Automatic wrapping')} value={p.wrap} change={wrap=>patch({wrap})}/>
        </div>
      </Card>
    </div>
    {removal==='blur'&&<Card title={t('Original subtitle removal')}>
      <div className="fields wide">
        {range('blur','Blur strength',2,36)}
      </div>
    </Card>}
    <Card title={t('Style matching')}>
      <Field label={t('Style mode')}><select value={p.styleMode} onChange={e=>patch({styleMode:e.target.value as Presentation['styleMode']})}>
        <option value="classic">{t('Classic white')}</option><option value="manual">{t('Custom style')}</option><option value="automatic">{t('Match the game')}</option><option value="hybrid">{t('Hybrid')}</option>
      </select></Field>
      {matchingStyle&&<p className="hint">{t('Font and style matching are estimates from visible glyphs.')}</p>}
      {p.styleMode==='hybrid'&&<div className="fields wide">{matching.map(([key,label])=>
        <Check key={key} label={t(label)} value={p.matching[key]} change={value=>patch({matching:{...p.matching,[key]:value}})}/>)}</div>}
    </Card>
    {p.styleMode!=='classic'&&<Card title={t('Manual appearance')}>
      <div className="fields wide">
        <Field label={t('Font family')}><input value={style.font} list="overlay-fonts" onChange={e=>update({font:e.target.value})}/>
          <datalist id="overlay-fonts">{families.map(font=><option key={font} value={font}/>)}</datalist>
        </Field>
        {field('size','Font size',10,96)}{field('weight','Font weight',100,900,50)}
        <Check label={t('Italic')} value={p.italic} change={italic=>patch({italic})}/>
        <Field label={t('Text color')}><input type="color" value={style.color} onChange={e=>update({color:e.target.value})}/></Field>
        {range('textOpacity','Text opacity',.05,1,.05)}
        <Field label={t('Alignment')}><select value={style.alignment} onChange={e=>update({alignment:e.target.value as Overlay['alignment']})}>
          <option value="left">{t('Left')}</option><option value="center">{t('Center')}</option><option value="right">{t('Right')}</option>
        </select></Field>
        {range('letterSpacing','Letter spacing',-2,8,.1)}{field('spacing','Line spacing',1,2.5,.05)}
        <Check label={t('Outline')} value={style.outline} change={outline=>update({outline})}/>
        {style.outline&&<>
          <Field label={t('Outline color')}><input type="color" value={p.outlineColor} onChange={e=>patch({outlineColor:e.target.value})}/></Field>
          {range('outlineWidth','Outline thickness',0,6,.1)}
        </>}
        <Check label={t('Shadow')} value={style.shadow} change={shadow=>update({shadow})}/>
        {style.shadow&&<>
          <Field label={t('Shadow color')}><input type="color" value={p.shadowColor} onChange={e=>patch({shadowColor:e.target.value})}/></Field>
          {range('shadowX','Shadow X',-20,20)}{range('shadowY','Shadow Y',-20,20)}{range('shadowBlur','Shadow blur',0,30)}
        </>}
        {mode!=='original'&&<>
          <Field label={t('Background')}><input type="color" value={style.background} onChange={e=>update({background:e.target.value})}/></Field>
          {field('opacity','Opacity',0,1,.05)}
          {field('radius','Radius',0,64)}
        </>}
        {['floating','above','below'].includes(mode)&&field('padding','Padding',0,64)}
        {mode==='floating'&&<>
          <Check label={t('Include original text')} value={style.mode==='both'} change={show=>update({mode:show?'both':'floating'})}/>
          {range('borderWidth','Border width',0,12)}
          {p.borderWidth>0&&<Field label={t('Border color')}><input type="color" value={p.borderColor} onChange={e=>patch({borderColor:e.target.value})}/></Field>}
        </>}
      </div>
    </Card>}
    <Card title={t('Performance')}>
      <div className="toolbar">
        <Button compact onClick={()=>preset(300,3600,1,0)}>{t('Low resource usage')}</Button>
        <Button compact onClick={()=>preset(140,1800,2,60)}>{t('Balanced')}</Button>
        <Button compact onClick={()=>preset(85,900,3,null)}>{t('Maximum responsiveness')}</Button>
      </div>
      <div className="fields wide">
        {removal==='reconstruct'&&<Field label={t('Reconstruction frame rate')}>
          <select value={p.reconstructionFps??'source'} onChange={e=>patch({reconstructionFps:e.target.value==='source'?null:Number(e.target.value) as 0|30|60})}>
            <option value="source">{t('Follow capture frame rate')}</option>
            <option value={60}>{t('Up to 60 FPS')}</option>
            <option value={30}>{t('Up to 30 FPS')}</option>
            <option value={0}>{t('Fixed interval')}</option>
          </select>
        </Field>}
        {advanced&&(removal!=='reconstruct'||p.reconstructionFps===0)&&range('refreshMs','Background refresh (ms)',80,2000,10)}
        {advanced&&range('quality','Reconstruction quality',1,3)}
        {matchingStyle&&range('styleMs','Style analysis period (ms)',300,12000,100)}
        {field('durationMs','Duration (ms)',400,60000,100)}{field('fadeMs','Fade (ms)',0,1500,10)}
        <Check label={t('Use compatible fallback')} value={p.fallback} change={fallback=>patch({fallback})}/>
      </div>
    </Card>
    <Card title={t('Modes included in hotkey cycle')}>
      <p className="hint">{t('Assign the optional cycle shortcut in Settings.')}</p>
      <div className="fields wide">{captionPositions.map(([id,label])=>{
        const current=p.cycle.map(mode=>mode==='above'||mode==='below'||mode==='floating'?mode:'original');
        return <Check key={id} label={t(label)} value={current.includes(id)}
          change={enabled=>patch({cycle:[...new Set(enabled?[...current,id]:current.filter(position=>position!==id))]})}/>;
      })}</div>
    </Card>
  </div>;
}
