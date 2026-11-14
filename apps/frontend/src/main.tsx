import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';
import App from './App.js';
import { ErrorBoundary } from './ui/ErrorBoundary.js';
import { UiModeProvider } from './ui/uiMode.js';
// The UI fonts (OFL), bundled: variable Inter and Source Serif 4 (#822).
import '@fontsource-variable/inter';
import '@fontsource-variable/source-serif-4';
import './styles.css';

const rootEl = document.getElementById('root');
if (rootEl) {
  createRoot(rootEl).render(
    <StrictMode>
      <ErrorBoundary>
        <UiModeProvider>
          <App />
        </UiModeProvider>
      </ErrorBoundary>
    </StrictMode>,
  );
}
