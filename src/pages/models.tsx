import { useState } from 'react';
import { Cpu, Download, FlaskConical, PlugZap, Trash2 } from 'lucide-react';
import { api } from '../api';
import { findCloudModel, standardCost, tokenRates, usd } from '../cloud-models';
import { useT } from '../i18n';
import { milliseconds, type CloudOptions, type Model, type ModelProgress, type TokenUsage } from '../types';
import { Button, Card, Empty, Field, NumberField, Status } from '../ui';
import type { EditProps } from './capture';
import { CloudConnection, CloudModelCatalog, ProviderField } from './cloud';

const catalog = [
  {name:'qwen3.5:9b', gb:6.6, quality:'Conversational model · tested in Hungarian'},
  {name:'translategemma:4b', gb:3.3, quality:'Fast translation specialist · slang varies'},
  {name:'translategemma:12b', gb:8.1, quality:'Translation specialist · slang can be literal'},
  {name:'translategemma:27b', gb:17, quality:'Translation specialist · largest variant'},
  {name:'qwen3:1.7b', gb:1.4, quality:'Basic · short lines'},
  {name:'qwen3:4b', gb:2.5, quality:'Good · can miss slang'},
  {name:'qwen3:8b', gb:5.2, quality:'Good · larger general model'},
  {name:'gemma2:9b', gb:5.4, quality:'Good · tested on Hungarian dialogue'},
  {name:'gemma3:4b', gb:3.4, quality:'Good · general multilingual chat'},
  {name:'gemma3:12b', gb:8.2, quality:'Strong · general multilingual chat'},
] as const;

function modelQuality(name:string) {
  const aliases:Record<string,string>={
    'translategemma:latest':'translategemma:4b','qwen3:latest':'qwen3:8b','qwen3.5:latest':'qwen3.5:9b',
    'gemma2:latest':'gemma2:9b','gemma3:latest':'gemma3:4b',
  };
  return catalog.find(model=>model.name===(aliases[name]??name))?.quality??'Translation quality not rated';
}

function resourceUse(gb:number) {
  if (gb < 2) return 'Low resource use';
  if (gb <= 4) return 'Moderate resource use';
  if (gb <= 7) return 'High resource use';
  return 'Very high resource use';
}
export type ModelProps = EditProps & {
  models: Model[]; online: boolean | undefined; error: string; refresh: () => Promise<void>;
  pulling: string; progress?: ModelProgress; pull: (model: string) => Promise<void>; running: boolean;
  keySaved: boolean; refreshCloudKey: () => Promise<void>;
};

export function ModelsPage(props: ModelProps) {
  const {settings,change,notify,models,online,error,refresh,pulling,progress,pull,running} = props;
  const t = useT();
  const local=settings.cloud.provider==='ollama';
  const [sample,setSample] = useState('We have to go now. The bridge won’t hold much longer.');
  const [result,setResult] = useState('');
  const [duration,setDuration] = useState('');
  const [measured,setMeasured] = useState<{options:CloudOptions;usage?:TokenUsage}>();
  const [testing,setTesting] = useState(false);
  const [glossary,setGlossary] = useState(() => Object.entries(settings.glossary).map(([a,b]) => a + '=' + b).join('\n'));
  const use = (model: string) => change({model});
  const test = async (count: number) => {
    setTesting(true);
    setResult('');
    setDuration('');
    setMeasured(undefined);
    try {
      const times = [];
      let last = '';
      for (let i=0; i<count; i++) {
        const started = performance.now();
        const output = await api.translation(settings,sample);
        times.push(performance.now()-started);
        last = output.text;
        if (!local) setMeasured({options:settings.cloud,usage:output.usage});
      }
      setResult(last);
      setDuration(times.map(milliseconds).join(' / '));
    } catch (error) { notify(t(String(error))); }
    finally { setTesting(false); }
  };
  const remove = async (model: string) => {
    if (!confirm(t('Delete this model from Ollama?') + '\n' + model)) return;
    try { await api.deleteModel(settings.endpoint,model); await refresh(); notify(t('Model deleted')); }
    catch (error) { notify(error); }
  };
  const activeInstalled = local?models.some(model => model.name === settings.model):props.keySaved&&!!settings.cloud.model.trim();
  const specialized = local&&/(?:^|\/)translategemma(?::|$)/.test(settings.model);
  const model=measured&&findCloudModel(measured.options);
  const actualCost=model&&measured?.usage ? standardCost(tokenRates(model),measured.usage) : undefined;
  const count=(tokens:number)=>tokens.toLocaleString(settings.locale);
  const details = (quality:string,gb:number)=> <>
    <small>{t(quality)}</small>
    <small>{t(resourceUse(gb))} · {t('Model size')} {gb.toLocaleString(settings.locale,{maximumFractionDigits:1})} GB</small>
  </>;
  return <div className="stack">
    {local?<Card title={t('Connection')} action={<Status active={!!online}>{t(online === undefined ? 'Checking…' : online ? 'Connected' : 'Offline')}</Status>}>
      <div className="form-row">
        <ProviderField settings={settings} change={change} disabled={running||testing}/>
        <Field label={t('Local endpoint')}><input value={settings.endpoint} onChange={e => change({endpoint:e.target.value})} /></Field>
        <Button onClick={() => void refresh()}><PlugZap size={16} />{t('Check connection')}</Button>
      </div>
      {error && <p className="warning">{error}</p>}
      {!online && <Button asChild variant="ghost"><a href="https://ollama.com/download/windows" target="_blank" rel="noreferrer">{t('Install or start Ollama')}</a></Button>}
    </Card>:<CloudConnection settings={settings} change={change} notify={notify} running={running||testing} keySaved={props.keySaved} refreshKey={props.refreshCloudKey}/>}
    {!local&&<CloudModelCatalog settings={settings} change={change} disabled={running||testing}/>}
    {local&&<div className="columns two">
      <Card title={t('Installed models')}>
        {!models.length && <Empty>{t('No local models found.')}</Empty>}
        {models.map(model => <div className="item-row" key={model.name}>
          <span className="tile-icon"><Cpu size={16} /></span><div className="grow"><strong>{model.name}</strong>{details(modelQuality(model.name),model.size/1e9)}</div>
          {settings.model === model.name ? <Status active>{t('Active')}</Status> : <Button compact onClick={() => use(model.name)}>{t('Use model')}</Button>}
          <Button variant="ghost" compact disabled={running || !!pulling} aria-label={t('Delete')} onClick={() => void remove(model.name)}><Trash2 size={15}/></Button>
        </div>)}
      </Card>
      <Card title={t('Recommended models')}>
        {catalog.map(({name:model,gb,quality}) => <div className="item-row" key={model}>
          <div className="grow"><strong>{model}</strong>{details(quality,gb)}</div>
          {models.some(installed => installed.name === model)
            ? <Button compact disabled={settings.model===model} onClick={() => use(model)}>{t(settings.model===model?'Active':'Use model')}</Button>
            : <Button compact disabled={!online || !!pulling} onClick={() => void pull(model)}><Download size={14}/>{t('Download')}</Button>}
        </div>)}
        <p className="hint">{t('Quality and resource labels are guides. RAM and VRAM use depend on the device and context length.')}</p>
        {pulling && <div className="stack progress">
          <p>{pulling} · {progress?.status ?? t('Starting')}</p>
          <progress max={progress?.total || undefined} value={progress?.total ? progress.completed : undefined} />
          <Button onClick={() => api.cancelPull().catch(notify)}>{t('Cancel download')}</Button>
        </div>}
      </Card>
    </div>}
    <div className="columns two">
      <Card title={t('Translation test')}>
        <Field label={t('Subtitle to translate')}><textarea value={sample} rows={4} onChange={e => setSample(e.target.value)} /></Field>
        <div className="toolbar">
          <Button variant="primary" disabled={!activeInstalled || testing || running} onClick={() => void test(1)}><FlaskConical size={16}/>{t('Translate sample')}</Button>
          {local&&<Button disabled={!activeInstalled || testing || running} onClick={() => void test(3)}>{t('Run benchmark')}</Button>}
        </div>
        {testing && <div className="skeleton" aria-label={t('Translating')} />}
        {result && <div className="readout"><small>{duration}</small>{result}</div>}
        {result&&measured&&<p className="hint">
          {measured.options.model} · {measured.usage ? <>
            {t('Input')} {count(measured.usage.input)} · {t('Output')} {count(measured.usage.output)} {t('tokens')}
            {measured.usage.cachedInput>0?' · '+t('Cached input')+' '+count(measured.usage.cachedInput):''}
            {actualCost!==undefined?' · '+t('Estimated standard cost')+' '+usd(actualCost,settings.locale):''}
          </> : t('The provider did not report token usage.')}
        </p>}
      </Card>
      <Card title={t('Inference settings')}>
        {specialized&&<p className="hint">{t('TranslateGemma translates the subtitle using the selected languages. Use a chat model for a custom prompt, glossary or previous dialogue.')}</p>}
        <div className="fields">
          <Field label={t('Source language')}><input value={settings.sourceLanguage} onChange={e => change({sourceLanguage:e.target.value})} /></Field>
          <Field label={t('Target language')}><input value={settings.targetLanguage} onChange={e => change({targetLanguage:e.target.value})} /></Field>
          {local&&!specialized&&<NumberField label={t('Temperature')} min={0} max={2} step={0.05} value={settings.temperature} change={temperature => change({temperature})} />}
          <NumberField label={t('Timeout (s)')} min={2} max={180} value={settings.timeoutSeconds} change={timeoutSeconds => change({timeoutSeconds})} />
          {local&&<Field label={t('Keep model loaded')}><input value={settings.keepAlive} onChange={e => change({keepAlive:e.target.value})} /></Field>}
          {!specialized&&<NumberField label={t('Context lines')} min={0} max={12} value={settings.contextLines} change={contextLines => change({contextLines})} />}
        </div>
        {!specialized&&<>
        <Field label={t('Scene and characters (optional)')}>
          <textarea rows={2} maxLength={360} value={settings.contextNote} onChange={e => change({contextNote:e.target.value})}/>
        </Field>
        <p className="hint">{t('Add character names or what is happening. Context lines include recent recognized dialogue. Set lines to 0 to disable dialogue context.')}</p>
        <Field label={t('System prompt')}><textarea rows={4} value={settings.prompt} onChange={e => change({prompt:e.target.value})} /></Field>
        <Field label={t('Glossary (one source=target per line)')}><textarea rows={4} value={glossary} onChange={e => {
          const text=e.target.value;
          setGlossary(text);
          const pairs=text.split('\n').flatMap(line => {
            const separator=line.indexOf('=');
            if (separator < 1) return [];
            const a=line.slice(0,separator).trim(), b=line.slice(separator+1).trim();
            return a && b ? [[a,b]] : [];
          });
          change({glossary:Object.fromEntries(pairs)});
        }} /></Field>
        </>}
      </Card>
    </div>
  </div>;
}
