import { useEffect, useLayoutEffect, useRef, useState, type CSSProperties, type PointerEventHandler, type ReactNode } from 'react';
import type { Caption, CaptionPosition, DisplayMode, Overlay, Presentation, Region, SubtitleRemoval } from './types';

export function modeKey(mode:Overlay['mode']):DisplayMode {
  if (mode==='translated'||mode==='both') return 'floating';
  return mode==='cover'?'solid':mode;
}

export function overlayPosition(style:Overlay):CaptionPosition {
  if (style.position) return style.position;
  if (style.presentation?.autoPosition===false) return 'floating';
  const mode=modeKey(style.mode);
  return mode==='floating'||mode==='above'||mode==='below'?mode:'original';
}

export function overlayRemoval(style:Overlay):SubtitleRemoval {
  if (style.removal) return style.removal;
  switch (modeKey(style.mode)) {
    case 'solid': return 'black';
    case 'adaptive': case 'pixelate': case 'blur': return 'blur';
    case 'reconstruct': return 'reconstruct';
    default: return 'off';
  }
}

export const presentationDefaults:Presentation = {
  autoPosition:true,followWindow:true,offsetX:0,offsetY:0,obsOffsetX:-18,gap:8,stabilization:.55,stableLayout:true,
  maskPadding:8,dilation:3,feather:4,blur:12,pixelSize:16,pixelStrength:1,algorithm:'boundary',fullLineMask:true,dimReconstruction:false,captionBackground:null,quality:2,
  refreshMs:140,reconstructionFps:null,styleMs:1800,fallback:true,styleMode:'classic',matching:{
    family:true,size:true,weight:true,italic:true,color:true,opacity:true,outline:true,shadow:true,spacing:true,alignment:true,background:true,
  },italic:false,textOpacity:1,outlineColor:'#000000',outlineWidth:.8,shadowColor:'#000000',
  shadowX:0,shadowY:2,shadowBlur:5,letterSpacing:0,borderColor:'#7a65b3',borderWidth:0,fit:'balance',
  minSize:17,maxSize:54,maxWidth:.92,wrap:true,cycle:['floating','original','above','below'],
};
export function normalizedOverlay(style:Overlay):Overlay {
  return {...style,position:overlayPosition(style),removal:overlayRemoval(style),mode:style.mode==='both'?'both':modeKey(style.mode),presentation:{
    ...presentationDefaults,...style.presentation,
    matching:{...presentationDefaults.matching,...style.presentation?.matching},
  }};
}

const position = (r:Region):CSSProperties => ({
  left:r.x*100+'%',top:r.y*100+'%',width:r.width*100+'%',height:r.height*100+'%',
});
const clamp=(n:number,min:number,max:number)=>Math.min(Math.max(n,min),Math.max(min,max));
const alpha=(color:string,opacity:number)=>color+Math.round(clamp(opacity,0,1)*255).toString(16).padStart(2,'0');

function wrapText(text: string, width:number, ctx:CanvasRenderingContext2D|null, letterSpacing:number, wrap:boolean):string[] {
  const measure=(value:string)=>(ctx?.measureText(value).width??value.length*9)+Math.max(0,value.length-1)*letterSpacing;
  return text.split('\n').flatMap(line=>{
    if (!wrap) return [line];
    const rows:string[]=[];
    let row='';
    for (const word of line.split(/\s+/u)) {
      const joined=row ? row+' '+word:word;
      if (measure(joined)<=width) {row=joined;continue;}
      if (row) rows.push(row);
      row='';
      for (const char of word) {
        if (row && measure(row+char)>width) {rows.push(row);row='';}
        row+=char;
      }
    }
    rows.push(row);
    return rows;
  });
}

function appearance(caption:Caption,w:number,preview:boolean) {
  const { visual }=caption;
  const saved=caption.style.presentation ?? presentationDefaults;
  const detected=visual?.detected;
  const classic=saved.styleMode==='classic'||saved.styleMode==='automatic'&&!detected;
  const style=classic?{...caption.style,font:'Segoe UI',weight:600,
    color:saved.styleMode==='automatic'?'#ffffff':caption.style.color,
    spacing:1.24,alignment:'center',outline:true,shadow:true}:caption.style;
  const p=classic?{...saved,italic:false,textOpacity:1,letterSpacing:0,outlineColor:'#000000',outlineWidth:1,
    shadowColor:'#000000',shadowX:0,shadowY:2,shadowBlur:4}:saved;
  const matches=(prop:keyof Presentation['matching'])=>
    !!visual?.detected && (p.styleMode==='automatic'||(p.styleMode==='hybrid'&&p.matching[prop]));
  const matchedFont=detected?.fontConfidence!=null;
  const sampleScale=visual?.viewportPixels?w/visual.viewportPixels:1;
  const manualScale=preview?Math.min(1,w/960):1;
  const frameScale=preview ? Math.max(.42,manualScale) : 1;
  const size=matches('size') ? detected!.size*sampleScale : style.size*frameScale;
  const weight=matches('weight')?(matchedFont?detected!.weight:600):style.weight;
  const family=matches('family')?(matchedFont?detected!.family:'Segoe UI'):style.font;
  const italic=matches('italic')?matchedFont&&detected!.italic:p.italic;
  const foreground=matches('color')?detected!.color:style.color;
  const opacity=matches('opacity')?detected!.opacity:p.textOpacity;
  const letter=matchedFont&&matches('spacing')?detected!.letterSpacing*sampleScale:p.letterSpacing*frameScale;
  const line=matches('spacing')?detected!.lineSpacing:style.spacing;
  const align=(matches('alignment')?detected!.alignment:style.alignment) as CSSProperties['textAlign'];
  const outlineColor=matches('outline')?detected!.outlineColor:p.outlineColor;
  const outlineWidth=matches('outline')?detected!.outlineWidth*sampleScale:style.outline?p.outlineWidth*frameScale:0;
  const shadowColor=matches('shadow')?detected!.shadowColor:p.shadowColor;
  const shadowX=matches('shadow')?detected!.shadowX*sampleScale:p.shadowX*frameScale;
  const shadowY=matches('shadow')?detected!.shadowY*sampleScale:p.shadowY*frameScale;
  const blur=matches('shadow')?detected!.shadowBlur*sampleScale:style.shadow?p.shadowBlur*frameScale:0;
  const bg=matches('background') ? alpha(detected!.background,detected!.backgroundOpacity) : alpha(style.background,style.opacity);
  return {size,weight,family,italic,foreground,opacity,letter,line,align,outlineColor,outlineWidth,shadowColor,shadowX,shadowY,blur,bg,frameScale};
}

function layout(caption:Caption,view:{width:number;height:number},preview:boolean,ctx:CanvasRenderingContext2D|null) {
  const {width:w,height:h}=view;
  const {style,visual,text}=caption;
  const p=style.presentation??presentationDefaults;
  const a=appearance(caption,w,preview);
  const mode=visual?.effectiveMode==='floating'?'floating':overlayPosition(style);
  const removal=overlayRemoval(style);
  const anchored=mode!=='floating';
  const stable=p.stableLayout;
  const anchor=visual?.anchor?.bounds??caption.region;
  const target=anchored?anchor:style;
  const alignToGlyphs=mode==='original'&&removal==='blur';
  const fallback=visual?.safeArea;
  const pad=anchored&&!['above','below'].includes(mode)?0:style.padding*a.frameScale;
  const limits=[p.minSize*a.frameScale,p.maxSize*a.frameScale];
  const base=clamp(a.size,limits[0],limits[1]);
  const widthCap=Math.min(w-4,w*p.maxWidth);
  const rawWidth=(anchored&&stable?style.width:target.width)*w;
  let width= Math.min(widthCap,mode==='floating'||!anchored?rawWidth:Math.max(rawWidth,Math.min(160*a.frameScale,widthCap)));
  const outside=anchored&&(mode==='above'||mode==='below');
  const onSource=anchored&&!outside;
  if (anchored && !outside && p.fit==='inside') width=Math.min(rawWidth,widthCap);
  width=Math.max(16,width);
  const offset=p.offsetX*a.frameScale;
  const offsetY=p.offsetY*a.frameScale;
  const minTop=fallback?fallback.y*h:0;
  const endY=fallback?(fallback.y+fallback.height)*h:h;
  const sourceTop=clamp(target.y*h+offsetY,minTop,endY-1);
  const leftAt=(outer:number)=>{
    const remainder=target.width*w-outer;
    const alignment=anchored?(a.align==='right'?remainder:a.align==='center'?remainder/2:0):0;
    return clamp(target.x*w+alignment+offset,0,w-outer);
  };
  const gap=p.gap*a.frameScale;
  const aboveSpace=anchor.y*h-gap+offsetY;
  const belowTop=(anchor.y+anchor.height)*h+gap+offsetY;
  const belowSpace=h-belowTop;
  const roomForCaption=limits[0]*a.line*(stable?1:Math.min(2,style.lines))+2*pad;
  const preferBelow=mode==='below';
  const preferredSpace=preferBelow?belowSpace:aboveSpace;
  const otherSpace=preferBelow?aboveSpace:belowSpace;
  const placeBelow=preferredSpace<roomForCaption&&otherSpace>preferredSpace ? !preferBelow : preferBelow;
  const heightAt=(outer:number)=>{
    if (outside) return placeBelow?belowSpace:aboveSpace;
    if (!onSource) return endY-minTop;
    const left=leftAt(outer);
    const bottom=(visual?.protected??[]).reduce((limit,rect)=>{
      const y=rect.y*h;
      return y>sourceTop && left<(rect.x+rect.width)*w && left+outer>rect.x*w
        ? Math.min(limit,y-1) : limit;
    },endY);
    return Math.max(1,bottom-sourceTop);
  };
  let availableHeight=heightAt(width);
  const sideRows=clamp(Math.floor((availableHeight-2*pad)/(limits[0]*a.line)),1,Math.min(2,style.lines));
  let size=stable&&outside?clamp((availableHeight-2*pad)/(sideRows*a.line),limits[0],base):base;
  const measure=(outer:number)=> {
    if (ctx) ctx.font=(a.italic?'italic ':'')+a.weight+' '+size+'px '+JSON.stringify(a.family);
    return wrapText(text,Math.max(1,outer-2*pad),ctx,a.letter,p.wrap);
  };
  let rows=measure(width);
  const fits=(value:string[])=>value.length<=style.lines && (outside
    ? value.length*size*a.line+2*pad<=availableHeight
    : (!onSource||value.length*size*a.line+2*pad<=availableHeight)
      && (p.fit!=='inside'||!anchored||value.length*size*a.line<=anchor.height*h));
  if (!stable && anchored && (p.fit==='expand'||p.fit==='balance')) {
    for (let count=0;count<5&&!fits(rows)&&width+2<widthCap;count++) {
      width=Math.min(widthCap,width*1.20+15);
      availableHeight=heightAt(width);
      rows=measure(width);
    }
  }
  if (!stable && (p.fit==='inside'||p.fit==='balance')) {
    for (let count=0;count<12&&!fits(rows)&&size>limits[0];count++) {
      size=Math.max(limits[0],size-1.5*a.frameScale);
      rows=measure(width);
    }
  }
  const hasOriginal=style.mode==='both'&&mode==='floating';
  if (onSource && rows.length*size*a.line>availableHeight) {
    if (p.wrap && p.fit!=='inside' && widthCap>width+2) {
      const wider=measure(widthCap);
      const widerHeight=heightAt(widthCap);
      if (wider.length<rows.length && widerHeight>=availableHeight) {
        width=widthCap;
        availableHeight=widerHeight;
        rows=wider;
      }
    }
    const minSize=Math.min(limits[0], Math.max(1,availableHeight/a.line));
    while (size>minSize && rows.length*size*a.line>availableHeight) {
      size=Math.max(minSize,size-1.5*a.frameScale);
      rows=measure(width);
    }
  } else if (stable && p.wrap && p.fit!=='inside') {
    const originalScale=hasOriginal?(caption.source.includes('\n')?2:1)*.72:0;
    for (let count=0;count<12&&size>limits[0]&&
         (rows.length>style.lines||(rows.length+originalScale)*size*a.line+2*pad>availableHeight);count++) {
      size=Math.max(limits[0],size-1.5*a.frameScale);
      rows=measure(width);
    }
  }
  const extra=hasOriginal?(caption.source.includes('\n')?2:1)*size*a.line*.72:0;
  const maxLines=clamp(Math.floor((availableHeight-2*pad-extra)/(size*a.line)),1,style.lines);
  const rendered=rows.slice(0,maxLines);
  if (rows.length>maxLines && rendered.length) rendered[rendered.length-1]=rendered[rendered.length-1].trimEnd()+'…';
  const innerWidth=Math.max(1,width-2*pad);
  const actualWidth=(row:string)=>(ctx?.measureText(row).width??row.length*size*.5)+Math.max(0,row.length-1)*a.letter;
  for (let i=0;i<rendered.length;i++) {
    let row=rendered[i];
    if (actualWidth(row)>innerWidth) {
      row=row.replace(/…$/,'');
      while (row && actualWidth(row+'…')>innerWidth) row=row.slice(0,-1);
      rendered[i]=row.trimEnd()+'…';
    }
  }
  const panelHeight=stable&&(mode==='floating'||outside)?Math.min(availableHeight,Math.min(style.lines,2)*size*a.line+2*pad+extra):0;
  const estimatedHeight=Math.max(panelHeight,Math.max(size*a.line,rendered.length*size*a.line)+2*pad+extra);
  const placedLeft=leftAt(width);
  const top=outside ? (placeBelow?belowTop:aboveSpace-estimatedHeight)
    : onSource ? sourceTop : target.y*h+offsetY;
  let placedTop=onSource ? top : clamp(top,minTop,endY-estimatedHeight);
  const sourceRow=visual?.anchor?.lines[0];
  if (alignToGlyphs&&sourceRow&&rendered[0]&&ctx) {
    const metrics=ctx.measureText(rendered[0]);
    // The line box includes leading and font descent. Match the centers of the visible glyphs.
    const glyphCenter=(size*a.line+metrics.fontBoundingBoxAscent-metrics.fontBoundingBoxDescent
      +metrics.actualBoundingBoxDescent-metrics.actualBoundingBoxAscent)/2;
    if (Number.isFinite(glyphCenter)) {
      const desired=(sourceRow.y+sourceRow.height/2)*h+offsetY-glyphCenter;
      placedTop=clamp(desired,minTop,sourceTop+Math.max(0,availableHeight-estimatedHeight));
    }
  }
  if (!onSource) {
    for (const rect of visual?.protected??[]) {
      const hudTop=rect.y*h;
      if (placedLeft<(rect.x+rect.width)*w && placedLeft+width>rect.x*w &&
          placedTop<(rect.y+rect.height)*h && placedTop+estimatedHeight>hudTop) {
        placedTop=Math.max(minTop,hudTop-estimatedHeight-3);
      }
    }
  }
  const pos:CSSProperties={left:placedLeft,top:placedTop,width};
  const speaker=anchored&&visual?.anchor?.speaker;
  const first=rendered[0]??'';
  const speakerIndent=speaker&&/^.{1,32}:/.test(first)&&a.align==='left'
    ? clamp(speaker.x*w+offset-placedLeft-pad,0,Math.max(0,innerWidth-actualWidth(first))) : 0;
  const background=p.captionBackground!=null||onSource||removal==='blur' ? 'transparent' : a.bg;
  const dim=(p.captionBackground ?? (removal==='reconstruct'&&p.dimReconstruction))
    && !(removal==='black'&&onSource);
  const box:CSSProperties={padding:pad,background,minHeight:panelHeight||undefined,borderRadius:style.radius*a.frameScale,
    border:mode==='floating'&&p.borderWidth>0?`${p.borderWidth*a.frameScale}px solid ${p.borderColor}`:undefined,
    fontFamily:a.family,fontSize:size,fontWeight:a.weight,fontStyle:a.italic?'italic':'normal',
    lineHeight:a.line,textAlign:a.align,letterSpacing:a.letter,color:alpha(a.foreground,a.opacity),
    textShadow:a.blur>0?`${a.shadowX}px ${a.shadowY}px ${a.blur}px ${a.shadowColor}`:undefined,
    WebkitTextStroke:a.outlineWidth>0?`${a.outlineWidth}px ${a.outlineColor}`:undefined,
    paintOrder:'stroke fill',whiteSpace:'pre',overflow:dim?'visible':'hidden'};
  let textCover:Region|undefined;
  if (removal==='black'&&onSource) {
    const textWidth=Math.min(innerWidth,Math.max(0,...rendered.map((row,index)=>
      actualWidth(row)+(index===0?speakerIndent:0))));
    const alignment=a.align==='right'?innerWidth-textWidth:a.align==='center'?(innerWidth-textWidth)/2:0;
    const textLeft=placedLeft+pad+alignment;
    const x=Math.max(0,Math.floor((textLeft-8)/8)*8);
    const right=Math.min(w,Math.ceil((textLeft+textWidth+8)/8)*8);
    const y=Math.max(0,Math.floor((placedTop-2)/4)*4);
    const bottom=Math.min(h,Math.ceil((placedTop+estimatedHeight+2)/4)*4);
    textCover={x:x/w,y:y/h,width:(right-x)/w,height:(bottom-y)/h};
  }
  return {pos,box,rendered,hasOriginal,speakerIndent,dim,textCover};
}

function GradientPatch({rect, colors, fade=0, guard=false}:{rect:Region;colors:number[][];fade?:number;guard?:boolean}) {
  const [a,b,c,d]=colors.map(rgb=>`rgb(${rgb.join(' ')})`);
  return <div className={guard?'subtitle-patch subtitle-cover':'subtitle-patch'} style={{...position(rect),...feather(fade)}}>
    <div className="patch-fill" style={{background:`linear-gradient(90deg, ${a}, ${b})`}}/>
    <div className="patch-fill" style={{background:`linear-gradient(90deg, ${c}, ${d})`,maskImage:'linear-gradient(transparent, black)'}}/>
  </div>;
}

function BlackPanel({source,text}:{source:Region;text?:Region}) {
  const [held,setHeld]=useState<{source:Region;area:Region}>();
  const needed=text?unionRect(source,text):source;
  const sameLane=held && Math.abs(held.source.y-source.y)<.08;
  const area=sameLane?unionRect(held.area,needed):needed;
  const changed=!sameLane || !equalRect(area,held.area);
  useLayoutEffect(()=>{
    if (changed) {
      setHeld({source,area});
      return;
    }
    if (needed.width*needed.height >= area.width*area.height*.76) return;
    const timer=window.setTimeout(()=>setHeld({source,area:needed}),1700);
    return ()=>clearTimeout(timer);
  },[changed,area.x,area.y,area.width,area.height,needed.x,needed.y,needed.width,needed.height,source.y]);
  return <div className="subtitle-patch" style={{...position(area),backgroundColor:'#000'}}/>;
}

function unionRect(a:Region,b:Region):Region {
  const x=Math.min(a.x,b.x);
  const y=Math.min(a.y,b.y);
  return {x,y,width:Math.max(a.x+a.width,b.x+b.width)-x,height:Math.max(a.y+a.height,b.y+b.height)-y};
}

const equalRect=(a:Region,b:Region)=>['x','y','width','height'].every(key=>
  Math.abs(a[key as keyof Region]-b[key as keyof Region])<1e-8);

function EffectLayer({caption,scale,textCover}:{caption:Caption;scale:number;textCover?:Region}) {
  const {patch,covers} = caption.visual ?? {};
  if (covers?.length) return <>
    {covers.map((cover,index)=><GradientPatch key={index} {...cover} guard/>)}
    {patch?.image&&<ImagePatch key={JSON.stringify(covers.map(cover=>cover.rect))} patch={patch} scale={scale}/>}
  </>;
  if (!patch) return null;
  const fade=patch.feather*scale;
  const css:CSSProperties={...position(patch.rect)};
  if (patch.colors) {
    return <GradientPatch rect={patch.rect} colors={patch.colors} fade={fade}/>;
  }
  if (patch.image) return <ImagePatch key={overlayRemoval(caption.style)} patch={patch} scale={scale}/>;
  if (overlayRemoval(caption.style)==='black') {
    return <BlackPanel key={overlayPosition(caption.style)} source={patch.rect} text={textCover}/>;
  }
  const p=caption.style.presentation??presentationDefaults;
  const detected=caption.visual?.detected;
  const auto=detected&&(p.styleMode==='automatic'||(p.styleMode==='hybrid'&&p.matching.background));
  return <div className="subtitle-patch" style={{...css,backgroundColor:auto?
    alpha(detected.background,Math.max(.65,detected.backgroundOpacity)):alpha(caption.style.background,caption.style.opacity),
    borderRadius:caption.style.radius*scale}}/>;
}

function ImagePatch({patch,scale}:{patch:NonNullable<NonNullable<Caption['visual']>['patch']>;scale:number}) {
  const [visible,setVisible]=useState<typeof patch>();
  const decoding=useRef(false);
  const queued=useRef(patch);
  const startDecode=useRef<()=>void>(()=>{});
  useEffect(()=>{
    let mounted=true;
    const decode=async()=>{
      const current=queued.current;
      decoding.current=true;
      const image=new Image();
      image.src=current.image!;
      try {
        await image.decode();
        if (mounted) setVisible(current);
      } catch {
        // Keep the previous decoded image while the next one is prepared.
      } finally {
        if (mounted) {
          if (current!==queued.current) void decode();
          else decoding.current=false;
        }
      }
    };
    startDecode.current=()=>{ if (!decoding.current) void decode(); };
    return ()=>{ mounted=false; decoding.current=false; };
  },[]);
  useEffect(()=>{
    queued.current=patch;
    startDecode.current();
  },[patch]);
  const frame=visible??patch;
  return <img alt="" draggable={false} className="subtitle-patch" src={frame.image!}
    style={{...position(frame.rect),...feather(frame.feather*scale)}}/>;
}

const feather=(fade:number):CSSProperties=>fade>0?{
  maskImage:`linear-gradient(90deg,transparent,#000 ${fade}px,#000 calc(100% - ${fade}px),transparent), linear-gradient(0deg,transparent,#000 ${fade}px,#000 calc(100% - ${fade}px),transparent)`,
  maskComposite:'intersect',
}:{};

export function CaptionView({caption,preview=false,fading=false,fadeMs=caption.style.fadeMs,children,onPointerDown,onPointerMove,onPointerUp}:{
  caption:Caption;preview?:boolean;fading?:boolean;fadeMs?:number;children?:ReactNode;
  onPointerDown?:PointerEventHandler<HTMLDivElement>;onPointerMove?:PointerEventHandler<HTMLDivElement>;onPointerUp?:PointerEventHandler<HTMLDivElement>;
}) {
  const element=useRef<HTMLDivElement>(null);
  const canvas=useRef<CanvasRenderingContext2D|null>(null);
  const [view,setView]=useState({width:0,height:0});
  useLayoutEffect(()=>{
    canvas.current=document.createElement('canvas').getContext('2d');
    const node=element.current!;
    const update=()=>setView({width:node.clientWidth,height:node.clientHeight});
    update();
    const observer=new ResizeObserver(update);
    observer.observe(node);
    return ()=>observer.disconnect();
  },[]);
  useEffect(()=>{
    if (!preview) return;
    const font=()=>setView(current=>({...current}));
    document.fonts.addEventListener('loadingdone',font);
    return ()=>document.fonts.removeEventListener('loadingdone',font);
  },[preview]);
  const result=caption.text&&view.width&&view.height ? layout(caption,view,preview,canvas.current):null;
  const scale=caption.visual?.viewportPixels?view.width/caption.visual.viewportPixels:1;
  const fade={opacity:fading?0:1,transition:fading?`opacity ${fadeMs}ms ease-out`:'none'};
  const holdCover=!!caption.visual?.covers?.length || !!caption.visual?.patch;
  const protectedAreas=caption.visual?.protected??[];
  const maskPosition=(offset:number,size:number)=>size>=1?'0%':`${offset/(1-size)*100}%`;
  const hudMask:CSSProperties=protectedAreas.length?{
    maskImage:Array(protectedAreas.length+1).fill('linear-gradient(#000,#000)').join(','),
    maskComposite:['subtract',...protectedAreas.map(()=>'add')].join(','),
    maskRepeat:'no-repeat',
    maskSize:['100% 100%',...protectedAreas.map(r=>`${r.width*100}% ${r.height*100}%`)].join(','),
    maskPosition:['0 0',...protectedAreas.map(r=>`${maskPosition(r.x,r.width)} ${maskPosition(r.y,r.height)}`)].join(','),
  }:{};
  const speakers=[...new Set(caption.source.split('\n').map(line=>line.match(/^\s*([^:：]{1,32})[:：]/u)?.[1].trim()).filter((name):name is string=>!!name))];
  const spoken=(row:string)=>{
    const colon=row.indexOf(':');
    const name=colon>0?row.slice(0,colon):'';
    const speakerIndex=speakers.findIndex(speaker=>speaker.toLocaleLowerCase()===name.toLocaleLowerCase());
    return speakerIndex>=0?<><span className={`caption-speaker caption-speaker-${speakerIndex%2}`}>{name}</span>{row.slice(colon)}</>:row;
  };
  return <div ref={element} className={'subtitle-surface'+(preview?' subtitle-surface-preview':'')}
    style={{clipPath:caption.visual?.safeArea
      ? 'inset('+caption.visual.safeArea.y*100+'% 0 '+(1-caption.visual.safeArea.y-caption.visual.safeArea.height)*100+'% 0)' : undefined,
      ...hudMask,...(!holdCover?fade:{})}}>
    {!!(view.width&&view.height)&&<EffectLayer caption={caption} scale={scale} textCover={result?.textCover}/>}
    {result && <>
      <div className={'subtitle-box'+(children?' subtitle-edit':'')} style={{...result.pos,...(holdCover?fade:{})}}
        onPointerDown={onPointerDown} onPointerMove={onPointerMove} onPointerUp={onPointerUp} onPointerCancel={onPointerUp}>
        <div className="caption-block" style={result.box}>
          {result.hasOriginal&&<div className="caption-source caption-source-preview">{caption.source}</div>}
          {result.rendered.map((row,index)=><div key={index} style={index===0&&result.speakerIndent?{paddingInlineStart:result.speakerIndent}:undefined}>
            {result.dim&&row?<span className="caption-row-shade">{spoken(row)}</span>:spoken(row)}
          </div>)}
        </div>
        {children}
      </div>
    </>}
  </div>;
}
