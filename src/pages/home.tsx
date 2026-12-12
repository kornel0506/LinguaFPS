import { useEffect, useState } from 'react';
import { Copy, Cpu, RefreshCw, SlidersHorizontal } from 'lucide-react';
import { api } from '../api';
import { normalizedOverlay, overlayPosition, overlayRemoval, presentationDefaults } from '../display';
import { useT } from '../i18n';
import { sourceKey, type Model, type Page, type Target } from '../types';
import { Button, Card, Check, Field, Status } from '../ui';
import type { EditProps } from './capture';
import { CloudModelField, ProviderField, providerNames } from './cloud';
import { SessionButtons, stageLabel, type SessionProps } from './session';
import { PositionField, RemovalField } from './overlay-picker';

type HomeProps = Pick<EditProps, 'settings' | 'change'> & SessionProps & {
  targets: Target[];
  refreshingTargets: boolean;
  refreshTargets: () => void;
  models: Model[];
  online?: boolean;
  ollamaInstalled?: boolean;
  keySaved: boolean;
  installingOllama: boolean;
  ollamaInstallProgress?: {stage:'downloading'|'installing'|'starting';downloaded:number;total:number|null};
  installOllama: () => void;
  navigate: (page: Page) => void;
};

export function HomePage(props: HomeProps) {
  const t = useT();
  const { settings, change, targets, models, online, ollamaInstalled, keySaved, installingOllama, ollamaInstallProgress, navigate, running, busy, live } = props;
  const local=settings.cloud.provider==='ollama';
  const modelInstalled=models.some(model=>model.name===settings.model);
  const source = sourceKey(settings.source);
  const sourceAvailable = targets.some(target => sourceKey(target.source) === source);
  const windowSelected = settings.source?.kind === 'window';
  const shareOverlay = windowSelected && settings.shareOverlay;
  const [obsUrl,setObsUrl]=useState('');
  const [obsUrlCopied,setObsUrlCopied]=useState(false);
  useEffect(()=>{
    let active=true;
    if(shareOverlay) void api.obsBrowserSourceUrl().then(url=>{if(active)setObsUrl(url)}).catch(()=>{if(active)setObsUrl('')});
    return ()=>{active=false};
  },[shareOverlay]);
  const style = normalizedOverlay(settings.overlay);
  const p = style.presentation;
  const position = overlayPosition(style);
  const removal = overlayRemoval(style);
  const shade = p.captionBackground ?? (removal==='reconstruct'?p.dimReconstruction:
    position!=='original'&&style.opacity>0);
  const changeText = (key:'size'|'color', value:number|string) => {
    const matching = p.styleMode==='automatic'?presentationDefaults.matching:p.matching;
    const presentation = {...p,matching:{...matching,[key]:false},styleMode:p.styleMode==='automatic'?'hybrid' as const:p.styleMode};
    if (key==='size'&&typeof value==='number') {
      change({overlay:{...style,size:value,presentation:{
        ...presentation,minSize:Math.min(p.minSize,value),maxSize:Math.max(p.maxSize,value),
      }}});
    } else if (key==='color'&&typeof value==='string') {
      change({overlay:{...style,color:value,presentation}});
    }
  };
  const chooseSource = (key: string) => change({
    source: targets.find(target => sourceKey(target.source) === key)?.source ?? null,
  });
  const prerequisite = !sourceAvailable ? 'Select a capture source.'
    : local ? (online === false ? 'Start Ollama to translate.' : online && !modelInstalled ? 'Select an installed model.' : '')
    : !keySaved ? 'Save an API key for this provider in AI Models.' : !settings.cloud.model.trim() ? 'Enter a valid online model ID.' : '';

  return <div className="stack home">
    <Card title={t('Translation')} className="home-controls" action={<Status active={running}>{t(stageLabel(live))}</Status>}>
      <div className="home-fields">
        <div className="home-source">
          <Field label={t('Capture source')}>
            <select value={source} disabled={running || busy} onChange={event => chooseSource(event.target.value)}>
              <option value="">{t('Select a window or display')}</option>
              {source && !sourceAvailable && <option value={source}>{t('Unavailable')}</option>}
              {(['window', 'monitor'] as const).map(kind => {
                const options = targets.filter(target => target.source.kind === kind);
                return options.length > 0 && <optgroup key={kind} label={t(kind === 'window' ? 'Windows' : 'Displays')}>
                  {options.map(target => <option key={sourceKey(target.source)} value={sourceKey(target.source)}>{target.name}</option>)}
                </optgroup>;
              })}
            </select>
          </Field>
          <Button onClick={props.refreshTargets} disabled={props.refreshingTargets} title={t('Refresh capture sources')} aria-label={t('Refresh capture sources')}><RefreshCw size={16}/></Button>
        </div>
        {local?<Field label={t('Current model')}>
          <select value={settings.model} disabled={!online || running || busy} onChange={event => change({model:event.target.value})}>
            {!modelInstalled && <option value={settings.model} disabled>{settings.model}</option>}
            {models.map(model => <option key={model.name} value={model.name}>{model.name}</option>)}
          </select>
        </Field>:<CloudModelField settings={settings} change={change} disabled={running||busy}/>}
        <Field label={t('Target language')}>
          <input value={settings.targetLanguage} disabled={running || busy} onChange={event => change({targetLanguage:event.target.value})}/>
        </Field>
        <ProviderField settings={settings} change={change} disabled={running||busy}/>
      </div>
      <div className="home-ollama">
        <span className="inline"><span className="tile-icon"><Cpu size={16}/></span>
          <strong>{local?'Ollama':t(providerNames[settings.cloud.provider])}</strong>
          <Status active={local?!!online:keySaved}>{t(local?(installingOllama?'Installing or starting Ollama…':online===undefined?'Checking…':online?'Connected':'Offline'):(keySaved?'API key saved':'API key missing'))}</Status></span>
        <div className="inline">
          {local && online === false && <Button compact disabled={installingOllama||ollamaInstalled===undefined} onClick={props.installOllama}>{t(installingOllama?(ollamaInstallProgress?.stage==='downloading'||ollamaInstallProgress?.stage==='installing'?'Installing Ollama…':'Starting Ollama…'):ollamaInstalled===undefined?'Checking…':ollamaInstalled?'Start Ollama':'Download and install Ollama')}</Button>}
          <Button compact variant="ghost" onClick={() => navigate('models')}>{t('AI Models')}</Button>
        </div>
      </div>
      {installingOllama&&<p className="hint">{t(ollamaInstallProgress?.stage==='downloading'?'Downloading Ollama…':ollamaInstallProgress?.stage==='installing'?'Installing Ollama…':'Starting Ollama…')}{ollamaInstallProgress?.stage==='downloading'&&ollamaInstallProgress.total?` ${Math.min(100,Math.round(ollamaInstallProgress.downloaded/ollamaInstallProgress.total*100))}%`:''}</p>}
      <div className="home-actions">
        <SessionButtons {...props} canStart={sourceAvailable && (local ? !!online&&modelInstalled : keySaved&&!!settings.cloud.model.trim())} />
        <Button variant="ghost" onClick={() => navigate('overlay')}><SlidersHorizontal size={15}/>{t('Subtitle appearance')}</Button>
      </div>
      {!running && prerequisite && <p className="hint">{t(prerequisite)}</p>}
      {live?.error && <p role="alert" className="warning">{t(live.error)}</p>}
      {running && live?.overlayNotice && <p className="hint">{t(live.overlayNotice)}</p>}
    </Card>
    <Card title={t('Subtitle appearance')} className="home-controls">
      <div className="home-caption-fields">
        <Field label={`${t('Font size')} · ${style.size} px`}>
          <input type="range" min={10} max={96} value={style.size} onChange={event=>changeText('size',Number(event.target.value))}/>
        </Field>
        <Field label={t('Text color')}>
          <input type="color" value={style.color} onChange={event=>changeText('color',event.target.value)}/>
        </Field>
        <PositionField overlay={style} change={overlay=>change({overlay})}/>
        <RemovalField overlay={style} change={overlay=>change({overlay})}/>
        <Field label={t('Subtitle style')}>
          <select value={p.styleMode==='hybrid'?'automatic':p.styleMode} onChange={event=>change({overlay:{...style,presentation:{...p,styleMode:event.target.value as typeof p.styleMode}}})}>
            <option value="classic">{t('Classic white')}</option>
            <option value="automatic">{t('Match the game')}</option>
            <option value="manual">{t('Custom style')}</option>
          </select>
        </Field>
        <Check label={t('Darken behind the translation')} value={shade}
          change={captionBackground=>change({overlay:{...style,presentation:{...p,captionBackground}}})}/>
      </div>
      <Check label={t('Show subtitles in OBS and Discord')} value={shareOverlay}
        disabled={!windowSelected || running || busy} change={shareOverlay=>change({shareOverlay})}/>
      {!windowSelected && <p className="hint">{t('Select the game window in LinguaPlay to share its subtitles.')}</p>}
      {shareOverlay && <>
        <Field label={`${t('OBS horizontal alignment')} · ${p.obsOffsetX}%`}>
          <input type="range" min={-30} max={30} step={1} value={p.obsOffsetX}
            onChange={event=>change({overlay:{...style,presentation:{...p,obsOffsetX:Number(event.target.value)}}})}/>
        </Field>
        <p className="hint">{t('Negative values move the subtitles left; positive values move them right.')}</p>
        <div className="home-source">
          <Field label={t('OBS Browser Source URL')}><input readOnly value={obsUrl} onFocus={event=>event.currentTarget.select()}/></Field>
          <Button disabled={!obsUrl} onClick={()=>{
            const input=document.querySelector<HTMLInputElement>('.home-source input[readonly]');
            if(!input)return;
            input.select();
            try{if(navigator.clipboard?.writeText) void navigator.clipboard.writeText(obsUrl).catch(()=>document.execCommand('copy'));else document.execCommand('copy')}
            finally{setObsUrlCopied(true);window.setTimeout(()=>setObsUrlCopied(false),1500)}
          }}><Copy size={15}/>{t(obsUrlCopied?'Copied':'Copy URL')}</Button>
        </div>
        <p className="hint">{t("Set the Browser Source width and height to the OBS base canvas resolution shown in Settings > Video. Place it above the game or YouTube capture and apply the same Fit to Screen transform to both. If the video source is cropped or moved, group both sources and transform the group. Use the horizontal alignment control above for any remaining OBS-only offset.")}</p>
      </>}
    </Card>
  </div>;
}
