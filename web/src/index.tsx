import { render } from 'solid-js/web';
import App from './App';
import { startMetaPolling } from './state/meta';
import './styles.css';

startMetaPolling();
render(() => <App />, document.getElementById('root')!);
