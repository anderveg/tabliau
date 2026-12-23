import './app.css';
import { mount } from 'svelte';
import App from './App.svelte';

const target = document.getElementById('app');
if (!target) {
  throw new Error('Élément racine #app introuvable');
}

mount(App, { target });

if (
  typeof window !== 'undefined' &&
  !('__TAURI_INTERNALS__' in window) &&
  'serviceWorker' in navigator
) {
  navigator.serviceWorker.register('/sw.js').catch(() => {});
}
