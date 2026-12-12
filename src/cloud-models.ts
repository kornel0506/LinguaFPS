import type { CloudOptions, Provider, TokenUsage } from './types';

type Price = { input: number; output: number; cachedInput: number };
export type CloudModel = {
  id: string;
  suitability: string;
  price: Price;
  freeTier?: boolean;
  priceChange?: { from: string; price: Price };
};

export const cloudModels: Record<Provider, readonly CloudModel[]> = {
  ollama: [],
  compatible: [],
  openai: [
    {id:'gpt-6-luna', suitability:'Budget pick · fast on short dialogue',
      price:{input:0.10, output:0.50, cachedInput:0.01}},
    {id:'gpt-5.4-mini', suitability:'Balanced · varied dialogue and context',
      price:{input:0.75, output:4.50, cachedInput:0.075}},
    {id:'gpt-6.1-terra', suitability:'Higher quality target · slang and ambiguous lines',
      price:{input:1.00, output:5.00, cachedInput:0.05}},
  ],
  gemini: [
    {id:'gemini-3.1-flash-lite', suitability:'Budget pick · fast on short dialogue',
      price:{input:0.25, output:1.50, cachedInput:0.025}, freeTier:true},
    {id:'gemini-3.5-flash-lite', suitability:'Balanced · tuned for high-volume translation',
      price:{input:0.30, output:2.50, cachedInput:0.03}, freeTier:true},
    {id:'gemini-3.8-flash', suitability:'Higher quality target · slang and ambiguous lines',
      price:{input:0.75, output:3.75, cachedInput:0.075}, freeTier:true,
      priceChange:{from:'2027-01-01', price:{input:1.50, output:7.50, cachedInput:0.15}}},
  ],
};

export const cloudPricingSources = {
  openai:'https://developers.openai.com/api/docs/pricing',
  gemini:'https://aistudio.google.com/docs/pricing',
};
export const cloudPricingChecked = '2026-11-30';

export function findCloudModel(options: CloudOptions) {
  const id=options.model.trim();
  return cloudModels[options.provider].find(model=>model.id===(options.provider==='gemini'?id.replace(/^models\//,''):id));
}

export function tokenRates(model: CloudModel, date=new Date()) {
  const change=model.priceChange;
  return change && date.toISOString().slice(0,10)>=change.from ? change.price : model.price;
}

export function standardCost(price: Price, usage: TokenUsage) {
  const cached=Math.min(usage.input, usage.cachedInput);
  return ((usage.input-cached)*price.input+cached*price.cachedInput+usage.output*price.output)/1_000_000;
}

export function usd(value:number, locale:string, precision=6) {
  return new Intl.NumberFormat(locale,{style:'currency',currency:'USD',currencyDisplay:'code',
    minimumFractionDigits:2,maximumFractionDigits:precision}).format(value);
}
