import { Match, Switch, createMemo, lazy } from 'solid-js';
import { route } from './lib/router';
import { TopBar } from './components/TopBar';
import { Sidebar } from './components/Sidebar';
import { Toasts } from './components/Toasts';
import EvPage from './pages/EvPage';
import { defaultSport } from './state/meta';

const OddsPage = lazy(() => import('./pages/OddsPage'));
const ArbPage = lazy(() => import('./pages/ArbPage'));
const SlipsPage = lazy(() => import('./pages/SlipsPage'));

export default function App() {
  const activeSport = createMemo(() => route().params.get('sport') || (route().page === 'odds' ? defaultSport() : 'all'));
  return (
    <div class="app">
      <TopBar />
      <div class="body">
        <Sidebar activeSport={activeSport()} />
        <main class="main">
          <Switch fallback={<EvPage />}>
            <Match when={route().page === 'odds'}>
              <OddsPage />
            </Match>
            <Match when={route().page === 'slips'}>
              <SlipsPage />
            </Match>
            <Match when={route().page === 'arbs'}>
              <ArbPage />
            </Match>
          </Switch>
        </main>
      </div>
      <Toasts />
    </div>
  );
}
