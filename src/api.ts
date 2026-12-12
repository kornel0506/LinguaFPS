import { Channel, invoke } from '@tauri-apps/api/core';
import type { AppUpdate, CloudOptions, DeviceMetrics, Diagnostics, History, Model, OllamaInstallProgress, Overlay, Preset, Profile, Region, Settings, Snapshot, Source, StudioPreview, Target, TokenUsage, UpdateProgress, UpdateStatus } from './types';

export const api = {
  settings: () => invoke<Settings>('load_settings'),
  save: (settings: Settings) => invoke<string[]>('save_settings', { settings }),
  closeSettingsSaved: () => invoke<void>('close_settings_saved'),
  updateStatus: () => invoke<UpdateStatus>('update_status'),
  checkUpdate: () => invoke<AppUpdate | null>('check_update'),
  downloadUpdate: (version:string, progress:(event:UpdateProgress)=>void) => {
    const channel=new Channel<UpdateProgress>();
    channel.onmessage=progress;
    return invoke<void>('download_update',{version,progress:channel});
  },
  installUpdate: (version:string) => invoke<void>('install_update',{version}),
  targets: () => invoke<Target[]>('targets'),
  languages: () => invoke<string[]>('ocr_languages'),
  preview: (settings: Settings, full: boolean, recognize: boolean) => invoke<Snapshot>('capture_preview', { settings, full, recognize }),
  models: (endpoint: string) => invoke<Model[]>('list_models', { endpoint }),
  ollamaInstalled: () => invoke<boolean>('ollama_installed'),
  startOllama: (endpoint: string) => invoke<Model[]>('start_ollama', { endpoint }),
  installOllama: (endpoint:string,progress:(event:OllamaInstallProgress)=>void) => {
    const channel=new Channel<OllamaInstallProgress>();
    channel.onmessage=progress;
    return invoke<Model[]>('install_ollama',{endpoint,progress:channel});
  },
  cloudKeyStatus: (options: CloudOptions) => invoke<boolean>('cloud_key_status', { options }),
  updateCloudKey: (options: CloudOptions, key: string|null) => invoke<void>('update_cloud_key', { options, key }),
  translation: (settings: Settings, text: string) => invoke<{text: string; inferenceMs: number | null; usage?:TokenUsage}>('test_translation', { settings, text }),
  pull: (endpoint: string, model: string) => invoke<void>('pull_model', { endpoint, model }),
  cancelPull: () => invoke<void>('cancel_download'),
  deleteModel: (endpoint: string, model: string) => invoke<void>('delete_model', { endpoint, model }),
  start: (settings: Settings, game: string) => invoke<void>('start_translation', { settings, game }),
  translationStatus: () => invoke<boolean>('translation_status'),
  control: (action: string) => invoke<void>('session_control', { action }),
  startStream: (settings: Settings) => invoke<void>('start_stream', { settings }),
  startPushfpsStream: (settings: Settings) => invoke<void>('start_pushfps_stream', { settings }),
  stopStream: () => invoke<void>('stop_stream'),
  streamStatus: () => invoke<{running:boolean;fps:number;targetFps:number;delayMs:number;bufferSeconds:number;processingMs:number;captureCopyMs:number;captureFps:number;resizeMs:number;packMs:number;encodeMs:number;compositeMs:number;transportMs:number;captureToOutputMs:number;frameBytes:number;pixelFormat:string;processedFps:number;droppedFrames:number;width:number;height:number}>('stream_status'),
  livePreview: (enabled: boolean) => invoke<void>('set_live_preview', { enabled }),
  profiles: () => invoke<Profile[]>('list_profiles'),
  saveProfile: (profile: Profile) => invoke<void>('save_profile', { profile }),
  deleteProfile: (id: string) => invoke<void>('delete_profile', { id }),
  history: (search = '', game = '', limit = 100) => invoke<History[]>('history', { search, game, limit }),
  clear: (kind: 'history' | 'cache') => invoke<void>('clear_data', { kind }),
  diagnostics: () => invoke<Diagnostics>('diagnostics'),
  presets: () => invoke<Preset[]>('list_presets'),
  savePreset: (preset: Preset) => invoke<void>('save_preset', { preset }),
  deletePreset: (name: string) => invoke<void>('delete_preset', { name }),
  metrics: () => invoke<DeviceMetrics>('system_metrics'),
  applyOverlay: (style: Overlay) => invoke<void>('apply_overlay_style',{style}),
  studio: (settings: Settings,demo:boolean,refresh:boolean) => invoke<StudioPreview>('studio_preview',{settings,demo,refresh}),
  testOverlay: (settings: Settings,demo: boolean) => invoke<void>('test_overlay',{settings,demo}),
  obsBrowserSourceUrl: () => invoke<string>('obs_browser_source_url').catch(() => 'http://127.0.0.1:19417/'),
  globalOverlay: () => invoke<Overlay>('global_overlay'),
  saveGlobalOverlay: (style:Overlay) => invoke<void>('save_global_overlay',{style}),
  renamePreset: (old:string,name:string) => invoke<void>('rename_preset',{old,name}),
  testScreen: () => invoke<Source>('open_test_screen'),
};

export function download(name: string, text: string, type: string) {
  const url = URL.createObjectURL(new Blob([text], { type }));
  const link = document.createElement('a');
  link.href = url;
  link.download = name;
  link.click();
  window.setTimeout(() => URL.revokeObjectURL(url), 1000);
}
