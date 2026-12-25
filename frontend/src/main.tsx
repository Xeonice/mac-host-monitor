import React from 'react';
import { createRoot } from 'react-dom/client';
import './styles/index.css';
import { I18nProvider } from './shared/i18n';
import { App } from './app/App';

createRoot(document.getElementById('root')!).render(
  <React.StrictMode>
    <I18nProvider>
      <App />
    </I18nProvider>
  </React.StrictMode>,
);
