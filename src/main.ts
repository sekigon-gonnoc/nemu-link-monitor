import { mount } from 'svelte';
import './style.css';

async function start() {
  // WebKitGTK can expose "C" as its language. uPlot reads it at module load
  // and passes it to Intl.NumberFormat, which requires a BCP 47 language tag.
  const original = Object.getOwnPropertyDescriptor(navigator, 'language');
  let normalized = false;
  try {
    Intl.getCanonicalLocales(navigator.language);
  } catch {
    Object.defineProperty(navigator, 'language', { value: 'en-US', configurable: true });
    normalized = true;
  }

  try {
    const { default: App } = await import('./App.svelte');
    mount(App, { target: document.getElementById('app')! });
  } finally {
    if (normalized) {
      if (original) Object.defineProperty(navigator, 'language', original);
      else Reflect.deleteProperty(navigator, 'language');
    }
  }
}

void start();
