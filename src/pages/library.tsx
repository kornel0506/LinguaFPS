import { useEffect, useRef, useState } from 'react';
import { Copy, Download, Pencil, Trash2, Upload } from 'lucide-react';
import { api, download } from '../api';
import { useT } from '../i18n';
import { milliseconds, sourceKey, type History, type Profile, type Target } from '../types';
import { Button, Card, Check, Empty, Field, GameIcon } from '../ui';
import type { EditProps } from './capture';
import { OverlayPicker } from './overlay-picker';

type ProfilesProps = EditProps & { profiles: Profile[]; refresh: () => Promise<void>; activate: (profile: Profile) => void };
export function ProfilesPage({profiles,refresh,activate,settings,notify}: ProfilesProps) {
  const t = useT();
  const [draft,setDraft] = useState<Profile>();
  const [search,setSearch] = useState('');
  const [reverse,setReverse] = useState(false);
  const [targets,setTargets] = useState<Target[]>([]);
  const input = useRef<HTMLInputElement>(null);
  const create = (target?: Target): Profile => ({
    id: crypto.randomUUID(), name: target?.name ?? '', executable: target?.executable ?? '',
    autoStart: false, updatedAt: 0, settings: {...settings, source:target?.source ?? settings.source},
  });
  const save = async (profile: Profile) => {
    try { await api.saveProfile(profile); await refresh(); setDraft(undefined); notify(t('Profile saved')); }
    catch (error) { notify(error); }
  };
  const chooseIcon=(file?:File)=>{
    if (!file || !draft) return;
    if (!['image/png','image/jpeg'].includes(file.type) || file.size>128*1024) {
      notify(t('Use a PNG or JPEG profile icon up to 128 KB.'));
      return;
    }
    const reader=new FileReader();
    reader.onload=()=>setDraft(current=>current?.id===draft.id && typeof reader.result==='string'
      ? {...current, icon:reader.result} : current);
    reader.onerror=()=>notify(reader.error);
    reader.readAsDataURL(file);
  };
  const remove = async (profile: Profile) => {
    if (!confirm(t('Delete this profile?') + '\n' + profile.name)) return;
    try { await api.deleteProfile(profile.id); await refresh(); }
    catch (error) { notify(error); }
  };
  const importFile = async (file?: File) => {
    if (!file) return;
    try {
      if (file.size > 500000) throw new Error('Profile file is too large.');
      const profile = JSON.parse(await file.text()) as Profile;
      await save({ ...profile,id:crypto.randomUUID(),autoStart:false });
    } catch (error) { notify(error); }
    finally { if (input.current) input.current.value=''; }
  };
  const visible = profiles.filter(profile => [profile.name,profile.executable].some(value => value.toLowerCase().includes(search.toLowerCase())))
    .sort((a,b) => a.name.localeCompare(b.name)*(reverse?-1:1));
  return <div className="stack">
    <Card title={t('Profiles')} action={<div className="inline">
      <input type="file" accept="application/json,.json" ref={input} hidden onChange={e => void importFile(e.target.files?.[0])}/>
      <Button compact onClick={() => input.current?.click()}><Upload size={14}/>{t('Import')}</Button>
      <Button compact variant="primary" onClick={() => setDraft(create())}>{t('New profile')}</Button>
    </div>}>
      <div className="form-row">
        <input aria-label={t('Search profiles')} placeholder={t('Search profiles')} value={search} onChange={e => setSearch(e.target.value)} />
        <Button onClick={() => setReverse(!reverse)}>{reverse ? 'Z–A' : 'A–Z'}</Button>
        <Button onClick={() => api.targets().then(list => {
          setTargets(list.filter(item => item.source.kind==='window')); setDraft(create());
        }).catch(notify)}>{t('Create from a running window')}</Button>
      </div>
      {!visible.length && <Empty>{t('No profiles saved yet.')}</Empty>}
      {visible.map(profile => <div key={profile.id} className="item-row">
        <GameIcon icon={profile.icon}/>
        <div className="grow"><strong>{profile.name}</strong><small>{profile.executable || profile.settings.model}</small></div>
        <Button compact onClick={() => activate(profile)}>{t('Use profile')}</Button>
        <Button compact variant="ghost" aria-label={t('Edit profile')} onClick={() => setDraft(profile)}><Pencil size={15}/></Button>
        <Button compact variant="ghost" aria-label={t('Duplicate')} onClick={() => setDraft({...profile,id:crypto.randomUUID(),name:(profile.name + ' (2)').slice(0,100),autoStart:false})}><Copy size={15}/></Button>
        <Button compact variant="ghost" aria-label={t('Export')} onClick={() => download('linguaplay-profile.json',JSON.stringify(profile,null,2),'application/json')}><Download size={15}/></Button>
        <Button compact variant="ghost" aria-label={t('Delete')} onClick={() => void remove(profile)}><Trash2 size={15}/></Button>
      </div>)}
    </Card>
    {draft && <Card title={t(profiles.some(profile => profile.id===draft.id) ? 'Edit profile' : 'New profile')}>
      {!!targets.length && <Field label={t('Capture source')}><select value={sourceKey(draft.settings.source)} onChange={e => {
        const target=targets.find(item => sourceKey(item.source)===e.target.value);
        if (target) setDraft({...draft,name:target.name,executable:target.executable,settings:{...draft.settings,source:target.source}});
      }}><option value="">{t('Select a window or display')}</option>{targets.map(item => <option key={item.source.id} value={sourceKey(item.source)}>{item.name}</option>)}</select></Field>}
      <div className="fields">
        <Field label={t('Profile name')}><input value={draft.name} maxLength={100} onChange={e => setDraft({...draft,name:e.target.value})}/></Field>
        <Field label={t('Executable name or path')}><input value={draft.executable} onChange={e => setDraft({...draft,executable:e.target.value})}/></Field>
        <Check label={t('Auto-start on launch')} value={draft.autoStart} change={autoStart => setDraft({...draft,autoStart})} />
      </div>
      <OverlayPicker overlay={draft.settings.overlay} change={overlay=>setDraft({...draft,settings:{...draft.settings,overlay}})}/>
      <div className="form-row">
        <GameIcon icon={draft.icon}/>
        <Field label={t('Profile icon')}><input type="file" accept="image/png,image/jpeg" onChange={event=>chooseIcon(event.target.files?.[0])}/></Field>
        {draft.icon && <Button onClick={()=>setDraft({...draft,icon:null})}>{t('Remove icon')}</Button>}
      </div>
      <p className="hint">{t('Uses the current capture, translation and overlay settings.')}</p>
      <div className="toolbar">
        <Button variant="primary" disabled={!draft.name.trim() || (draft.autoStart && !draft.executable.trim())} onClick={() => void save(draft)}>{t('Save profile')}</Button>
        <Button onClick={() => {setDraft(undefined);setTargets([]);}}>{t('Back')}</Button>
      </div>
    </Card>}
  </div>;
}

export function HistoryPage({ version, notify }: {version: number; notify: (error: unknown) => void}) {
  const t = useT();
  const [search,setSearch] = useState('');
  const [game,setGame] = useState('');
  const [items,setItems] = useState<History[]>([]);
  const [loading,setLoading] = useState(true);
  useEffect(() => {
    let disposed=false;
    const timer=setTimeout(() => {
      api.history(search,game,250).then(result => { if (!disposed) setItems(result); }).catch(notify)
        .finally(() => { if (!disposed) setLoading(false); });
    }, 160);
    return () => { disposed=true; clearTimeout(timer); };
  }, [search,game,version]);
  const clear = async () => {
    if (!confirm(t('Permanently clear translation history?'))) return;
    try { await api.clear('history'); setItems([]); }
    catch (error) { notify(error); }
  };
  const exportItems = async (format: 'txt' | 'json') => {
    try {
      const results = await api.history(search,game,50_000);
      const content = format==='json' ? JSON.stringify(results,null,2)
        : results.map(row => new Date(row.timestamp).toLocaleString() + ' · ' + row.game + '\n' + row.source + '\n' + row.translated).join('\n\n');
      download('linguaplay-history.'+format,content,format==='json'?'application/json':'text/plain');
    } catch (error) { notify(error); }
  };
  return <Card title={t('Translation History')}>
    <div className="form-row">
      <input placeholder={t('Search subtitles')} aria-label={t('Search subtitles')} value={search} onChange={e => setSearch(e.target.value)} />
      <input placeholder={t('All games')} aria-label={t('Game filter')} value={game} onChange={e => setGame(e.target.value)} />
    </div>
    <div className="toolbar">
      <Button onClick={() => void exportItems('txt')}><Download size={15}/>{t('Export TXT')}</Button>
      <Button onClick={() => void exportItems('json')}><Download size={15}/>{t('Export JSON')}</Button>
      <Button variant="danger" onClick={() => void clear()}><Trash2 size={15}/>{t('Clear history')}</Button>
    </div>
    {loading ? <div className="skeleton" aria-label={t('Checking…')}/> : !items.length && <Empty>{t('No matching translations.')}</Empty>}
    {items.map((row,index) => <div key={row.timestamp + ':' + index} className="history-row">
      <div className="history-meta"><span>{row.game}</span><time>{new Date(row.timestamp).toLocaleString()}</time><span>{milliseconds(row.latencyMs)}</span>{row.cached && <span>{t('Cache hit')}</span>}</div>
      <div className="history-text"><div><small>{t('Clean source')}</small>{row.source}</div><div><small>{t('Translation')}</small>{row.translated}</div>
        <Button variant="ghost" compact aria-label={t('Copy translation')} onClick={() => navigator.clipboard.writeText(row.translated).then(() => notify(t('Copied'))).catch(notify)}><Copy size={15}/></Button>
      </div>
    </div>)}
  </Card>;
}
