import { useEffect, useState } from 'react';
import { api } from '../api';
import { cloudModels, cloudPricingChecked, cloudPricingSources, findCloudModel, standardCost, tokenRates, usd } from '../cloud-models';
import { useT } from '../i18n';
import type { Provider } from '../types';
import { Button, Card, Field, Status } from '../ui';
import type { EditProps } from './capture';

export const providerNames: Record<Provider, string> = {
  ollama: 'Ollama (local)',
  openai: 'OpenAI (ChatGPT)',
  gemini: 'Google Gemini',
  compatible: 'OpenAI-compatible API',
};

export function ProviderField({settings,change,disabled}: Pick<EditProps,'settings'|'change'> & {disabled?:boolean}) {
  const t=useT();
  return <Field label={t('Translation provider')}>
    <select value={settings.cloud.provider} disabled={disabled} onChange={event=>{
      const provider=event.target.value as Provider;
      const current=settings.cloud;
      if (provider===current.provider) return;
      const savedModels={...current.savedModels};
      if (current.provider!=='ollama'&&current.model.trim()) savedModels[current.provider]=current.model;
      change({cloud:{...current,provider,model:savedModels[provider]??cloudModels[provider][0]?.id??'',savedModels}});
    }}>
      {Object.entries(providerNames).map(([id,name])=><option key={id} value={id}>{t(name)}</option>)}
    </select>
  </Field>;
}

export function CloudModelField({settings, change, disabled}: Pick<EditProps,'settings'|'change'> & {disabled?:boolean}) {
  const t=useT();
  const options=settings.cloud;
  const available=cloudModels[options.provider];
  const selected=findCloudModel(options);
  const [editing,setEditing]=useState<{provider:Provider;model:string}>();
  const custom=!selected || (editing?.provider===options.provider && editing.model===options.model);
  const select=(model:string)=>change({cloud:{...options,model}});
  return <div className="cloud-model-field">
    {available.length>0&&<Field label={t('Online model')}>
      <select value={custom?'':selected.id} disabled={disabled} onChange={event=>{
        const model=event.target.value;
        if (model) {setEditing(undefined); select(model);}
        else setEditing({provider:options.provider,model:options.model});
      }}>
        {available.map((model,index)=><option key={model.id} value={model.id}>
          {model.id}{index===0?' · '+t('Budget pick'):''}
        </option>)}
        <option value="">{t('Custom model ID')}</option>
      </select>
    </Field>}
    {custom&&<Field label={t('Online model ID')}>
      <input value={options.model} disabled={disabled} spellCheck={false} onChange={event=>{
        setEditing({provider:options.provider,model:event.target.value});
        select(event.target.value);
      }}/>
    </Field>}
  </div>;
}

export function CloudModelCatalog({settings,change,disabled}: Pick<EditProps,'settings'|'change'> & {disabled:boolean}) {
  const t=useT();
  const options=settings.cloud;
  const models=cloudModels[options.provider];
  const selected=findCloudModel(options);
  if (options.provider!=='openai'&&options.provider!=='gemini') {
    return <Card title={t('Online model pricing')}>
      <p className="hint">{t('For a custom API, model prices and credits are set by its provider. The translation test shows token counts when supplied.')}</p>
    </Card>;
  }
  const date=new Date();
  return <Card title={t('Online models')} action={<a href={cloudPricingSources[options.provider]}
    target="_blank" rel="noreferrer">{t('Provider pricing')}</a>}>
    <div className="cloud-catalog">
      {models.map(model=>{
        const rate=tokenRates(model,date);
        const sample=standardCost(rate,{input:250_000,output:35_000,cachedInput:0});
        return <div className="item-row" key={model.id}>
          <div className="grow">
            <strong>{model.id}</strong>
            <small>{t(model.suitability)}{model.freeTier?' · '+t('Free tier available'):''}</small>
            <small>{t('Input')} {usd(rate.input,settings.locale,3)} · {t('Output')} {usd(rate.output,settings.locale,3)} {t('per million tokens')}</small>
            <small>{t('Estimated per 1,000 lines')} {usd(sample,settings.locale,4)}</small>
            {model.priceChange&&date.toISOString().slice(0,10)<model.priceChange.from&&
              <small>{t('Rates from')} {new Date(model.priceChange.from+'T12:00:00Z').toLocaleDateString(settings.locale)}
                {' · '}{t('Input')} {usd(model.priceChange.price.input,settings.locale,3)} · {t('Output')} {usd(model.priceChange.price.output,settings.locale,3)} {t('per million tokens')}</small>}
          </div>
          {selected?.id===model.id?<Status active>{t('Active')}</Status>:
            <Button compact disabled={disabled} onClick={()=>change({cloud:{...options,model:model.id}})}>{t('Use model')}</Button>}
        </div>;
      })}
    </div>
    <p className="hint">{t('Comparison uses standard paid text rates and 250 input plus 35 output tokens per line. Context, reasoning, caching and free tier limits affect actual cost.')}</p>
    <p className="hint">{t('Suitability labels are estimates for game dialogue. Test a line to compare wording, speed and token use.')}</p>
    <p className="hint">{t('Prices checked on')} {new Date(cloudPricingChecked+'T12:00:00Z').toLocaleDateString(settings.locale)}</p>
  </Card>;
}

export function CloudConnection({settings,change,notify,running,keySaved,refreshKey}: EditProps & {
  running: boolean; keySaved: boolean; refreshKey: () => Promise<void>;
}) {
  const t=useT();
  const options=settings.cloud;
  const [key,setKey]=useState('');
  const [busy,setBusy]=useState(false);
  useEffect(()=>setKey(''),[options.provider,options.baseUrl]);
  const ready=options.provider!=='compatible'||options.baseUrl.trim().length>0;
  const store=async (value:string|null)=>{
    setBusy(true);
    try {
      await api.updateCloudKey(options,value);
      setKey('');
      await refreshKey();
    } catch (error) { notify(t(String(error))); }
    finally {setBusy(false);}
  };
  return <Card title={t('Online translation')} action={<Status active={keySaved}>{t(keySaved?'API key saved':'API key missing')}</Status>}>
    <div className="fields wide">
      <ProviderField settings={settings} change={change} disabled={running||busy}/>
      <CloudModelField settings={settings} change={change} disabled={running||busy}/>
      {options.provider==='compatible'&&<Field label={t('HTTPS API base URL')}>
        <input value={options.baseUrl} disabled={running||busy} placeholder="https://api.example.com/v1"
          onChange={event=>change({cloud:{...options,baseUrl:event.target.value}})}/>
      </Field>}
    </div>
    <form className="form-row cloud-key" onSubmit={event=>{event.preventDefault();if (ready&&key.trim()&&!busy&&!running) void store(key);}}>
      <Field label={t('API key')}><input type="password" value={key} autoComplete="off" spellCheck={false}
        maxLength={4096} disabled={!ready||running||busy} onChange={event=>setKey(event.target.value)}/></Field>
      <Button type="submit" disabled={!ready||!key.trim()||running||busy}>{t('Save API key')}</Button>
      {keySaved&&<Button type="button" variant="ghost" disabled={running||busy} onClick={()=>void store(null)}>{t('Remove API key')}</Button>}
    </form>
    <p className="hint">{t('Online translation sends recognized subtitle text and configured context to the selected provider. API charges may apply.')}</p>
  </Card>;
}
