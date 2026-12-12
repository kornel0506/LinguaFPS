import { useEffect, useRef, useState } from 'react';
import { listen } from '@tauri-apps/api/event';
import { invoke } from '@tauri-apps/api/core';
import { CaptionView, overlayPosition, overlayRemoval } from './display';
import type { Caption } from './types';

type OverlayFrame = { revision: number; caption: Caption | null };

export function NativeOverlay() {
  const [frame, setFrame] = useState<OverlayFrame>({ revision: 0, caption: null });
  const [fadingCue, setFadingCue] = useState<string>();
  const element = useRef<HTMLDivElement>(null);
  const reportedKey = useRef('');

  useEffect(() => {
    let disposed = false;
    const apply = (incoming: OverlayFrame) => {
      if (!disposed) setFrame(current => incoming.revision > current.revision ? incoming : current);
    };
    const subscription = listen<OverlayFrame>('caption', ({payload}) => apply(payload));
    void subscription.then(() => invoke<OverlayFrame>('caption_snapshot')).then(apply).catch(console.warn);
    return () => {
      disposed = true;
      void subscription.then(remove => remove()).catch(console.warn);
    };
  }, []);

  const { caption, revision } = frame;
  const measure = new URLSearchParams(location.search).has('measure');
  const fade = caption ? Math.min(caption.style.fadeMs, Math.floor(caption.style.durationMs / 3)) : 0;
  const cue = caption?.cueId;
  const deadline = caption?.displayUntil;
  const fadeKey=caption&&deadline&&deadline>0?`${cue}/${deadline}`:undefined;
  useEffect(() => {
    if (fadeKey === undefined || deadline === undefined) return;
    const timer = window.setTimeout(() => setFadingCue(fadeKey), Math.max(0, deadline - Date.now() - fade));
    return () => clearTimeout(timer);
  }, [fadeKey, deadline, fade]);

  useEffect(() => {
    if (!caption || (!caption.text && !measure)) { reportedKey.current=''; return; }
    const patch = caption.visual?.patch;
    const protectedAreas = caption.visual?.protected ?? [];
    const key = measure ? String(revision) : [caption.cueId, overlayPosition(caption.style), overlayRemoval(caption.style), patch?.image ? 'pixels' : patch?.colors ? 'gradient' : patch ? 'solid' : 'uncovered', caption.style.presentation?.captionBackground, !!protectedAreas.length].join('|');
    if (reportedKey.current === key) return;
    const started = performance.now();
    let disposed = false;
    let paint = requestAnimationFrame(check);
    function check() {
      const rect = element.current?.querySelector(caption?.text?'.subtitle-box':'.subtitle-patch')?.getBoundingClientRect();
      const image = element.current?.querySelector<HTMLImageElement>('img.subtitle-patch');
      const surface = element.current?.querySelector('.subtitle-surface');
      const covers = caption?.visual?.covers?.length ?? 0;
      const guardReady = !measure || covers===0 || surface?.querySelectorAll('.subtitle-cover').length===covers;
      const cover = surface?.querySelector('.subtitle-patch');
      let blackReady = !measure || !patch || overlayRemoval(caption!.style)!=='black'
        || !!cover&&getComputedStyle(cover).backgroundColor==='rgb(0, 0, 0)';
      if (measure && blackReady && cover && overlayRemoval(caption!.style)==='black' && overlayPosition(caption!.style)==='original') {
        const block=surface?.querySelector('.caption-block');
        if (block) {
          const bounds=cover.getBoundingClientRect();
          const nodes=document.createTreeWalker(block,NodeFilter.SHOW_TEXT);
          const glyph=document.createRange();
          for (let node=nodes.nextNode();node&&blackReady;node=nodes.nextNode()) {
            glyph.selectNodeContents(node);
            const line=glyph.getBoundingClientRect();
            blackReady=line.left>=bounds.left-1 && line.right<=bounds.right+1
              && line.top>=bounds.top-1 && line.bottom<=bounds.bottom+1;
          }
        }
      }
      const maskVerified = protectedAreas.length > 0 && !!surface &&
        getComputedStyle(surface).maskComposite.startsWith('subtract');
      if (guardReady && blackReady && rect && rect.width > 0 && rect.height > 0 && rect.bottom > 0
        && rect.right > 0 && rect.top < innerHeight && rect.left < innerWidth
        && (!patch?.image || (image?.getAttribute('src') === patch.image && image.naturalWidth > 0))) {
        void invoke<boolean>('caption_rendered', {revision, top:rect.top/innerHeight, bottom:rect.bottom/innerHeight, left:rect.left/innerWidth, right:rect.right/innerWidth, maskVerified}).then(accepted => {
          if (!disposed && accepted) reportedKey.current=key;
        }).catch(console.warn);
      } else if (performance.now() - started < 350) {
        paint = requestAnimationFrame(check);
      }
    }
    return () => {
      disposed = true;
      cancelAnimationFrame(paint);
    };
  }, [caption, revision, measure]);

  return <div className="overlay-root" ref={element}>
    {caption && <CaptionView caption={caption} fading={fadeKey!==undefined&&fadingCue===fadeKey} fadeMs={fade}/>}
  </div>;
}

const lines = [
  'Mara: We have to go now.\nThe bridge won’t hold much longer.',
  'The lights are still on. Someone must be inside.',
  'Tomas: That’s the last of them. Let’s head home.',
  'I never thought I’d see this place again.',
  'Hold on. Did you hear that?',
  '',
];

export function TestScreen() {
  const [index, setIndex] = useState(0);
  const initialInterval = Number(new URLSearchParams(location.search).get('cycle'));
  const [cycle, setCycle] = useState(initialInterval > 0);
  const [intervalMs, setIntervalMs] = useState(initialInterval >= 350 ? initialInterval : 6000);
  const next = () => setIndex(value => (value + 1) % lines.length);
  useEffect(() => {
    if (!cycle) return;
    const timer = setInterval(next, intervalMs);
    return () => clearInterval(timer);
  }, [cycle, intervalMs]);
  const moving = new URLSearchParams(location.search).get('motion')==='1';
  const fast = new URLSearchParams(location.search).has('fast');
  const hud = new URLSearchParams(location.search).get('hud')==='1';
  const crowd = new URLSearchParams(location.search).has('crowd');
  const entry = new URLSearchParams(location.search).has('entry');
  const hold = new URLSearchParams(location.search).has('hold');
  const objective = new URLSearchParams(location.search).has('objective');
  const robbery = new URLSearchParams(location.search).has('robbery');
  return <main className={'test-screen'+(moving?' test-screen-motion':'')}>
    {fast && <div className="test-fast-motion" aria-hidden="true"/>}
    <div className="test-controls"><strong>Subtitle test utility</strong>
      <label><input type="checkbox" checked={cycle} onChange={event => setCycle(event.target.checked)} /> Cycle subtitles automatically</label>
      <label className="test-interval">Interval
        <select value={intervalMs} onChange={event => setIntervalMs(Number(event.target.value))}>
          <option value={6000}>6 s</option><option value={1500}>1.5 s</option>
          <option value={750}>750 ms</option><option value={350}>350 ms</option>
        </select>
      </label>
      <button className="button subtle" onClick={next}>Next subtitle</button>
    </div>
    {hud && <>
      <div className="test-item test-item-upper">Ancient Silver Sword of the Northern Guard</div>
      <div className="test-item test-item-near" hidden>Inventory Relic of the Forgotten Kingdom</div>
    </>}
    <div className="test-line" style={robbery?{top:'57%'}:undefined}>{robbery||entry&&index===0?'':hold&&index===0?'Cal: We have to go now.':objective&&index===0?'Cal: We need to leave before the guards catch us.':crowd&&index===0?'Cal: We have to go now.\nMerrin: I will wait by the ship.':lines[index]}</div>
    {objective && <div className="test-line" style={{top:'83%',fontSize:19}}>Go to Delights</div>}
    {robbery&&<div className="test-line" style={{top:'86%',fontSize:19}}>Rob the <span style={{color:'#e993ad'}}>diner</span></div>}
  </main>;
}
