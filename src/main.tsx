import { createRoot } from 'react-dom/client';
import { App } from './app';
import { NativeOverlay, TestScreen } from './secondary';
import './styles.css';

const view = new URLSearchParams(location.search).get('view');
if (view === 'overlay') document.documentElement.classList.add('transparent');
createRoot(document.getElementById('root')!).render(view === 'overlay' ? <NativeOverlay /> : view === 'test' ? <TestScreen /> : <App />);
