import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';
import { boot } from './api/actions';
import { App } from './App';
import './index.css';

createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <App />
  </StrictMode>,
);

void boot();
