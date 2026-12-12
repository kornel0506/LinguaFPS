import { overlayPosition, overlayRemoval } from '../display';
import { useT } from '../i18n';
import type { CaptionPosition, Overlay, SubtitleRemoval } from '../types';
import { Field } from '../ui';

export const captionPositions: [CaptionPosition, string][] = [
  ['original', 'At the original'],
  ['above', 'Above the original'],
  ['below', 'Below the original'],
  ['floating', 'Custom position'],
];

const removals: [SubtitleRemoval, string][] = [
  ['off', 'Off'],
  ['black', 'Black cover'],
  ['blur', 'Gaussian blur'],
  ['reconstruct', 'Background reconstruction'],
];

type Props = {overlay: Overlay; change: (next: Overlay) => void};

export function PositionField({overlay, change}: Props) {
  const t=useT();
  return <Field label={t('Translation position')}>
    <select value={overlayPosition(overlay)} onChange={event=>change({...overlay,position:event.target.value as CaptionPosition})}>
      {captionPositions.map(([value,label])=><option key={value} value={value}>{t(label)}</option>)}
    </select>
  </Field>;
}

export function RemovalField({overlay, change}: Props) {
  const t=useT();
  return <Field label={t('Remove original subtitle')}>
    <select value={overlayRemoval(overlay)} onChange={event=>{
      const removal=event.target.value as SubtitleRemoval;
      const p=overlay.presentation;
      const presentation=removal==='reconstruct'
        ? {...p,algorithm:p.algorithm==='boundary'?'diffusion' as const:p.algorithm,fullLineMask:true}
        : p;
      change({...overlay,removal,presentation});
    }}>
      {removals.map(([value,label])=><option key={value} value={value}>{t(label)}</option>)}
    </select>
  </Field>;
}

export function OverlayPicker({overlay, change}: Props) {
  const t=useT();
  return <div className="fields wide">
    <PositionField overlay={overlay} change={change}/>
    <RemovalField overlay={overlay} change={change}/>
    <Field label={t('Subtitle style')}>
      <select value={overlay.presentation.styleMode} onChange={event=>change({
        ...overlay,presentation:{...overlay.presentation,styleMode:event.target.value as Overlay['presentation']['styleMode']},
      })}>
        <option value="classic">{t('Classic white')}</option>
        <option value="automatic">{t('Match the game')}</option>
        <option value="manual">{t('Custom style')}</option>
        {overlay.presentation.styleMode==='hybrid'&&<option value="hybrid">{t('Hybrid')}</option>}
      </select>
    </Field>
  </div>;
}
