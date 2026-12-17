const {normalize} = require('../../../shared/UiPreferences');

const prefix = 'inpx-web-ui-v1:';
const has = value => Object.keys(value).length > 0;
const diff = (value, base) => Object.fromEntries(Object.entries(value).filter(([key, item]) => item !== base[key]));

function snapshot(settings) {
    const ui = normalize(settings);
    if (!ui.themeMode && typeof settings?.darkTheme === 'boolean')
        ui.themeMode = settings.darkTheme ? 'dark' : 'light';
    return ui;
}

// Keep the device choice and unsent edits separate per profile. No session data
// is part of the transfer, even when upgrading an old browser.
function createUiSync(store, send, storage) {
    function read(key) {
        try { return JSON.parse((storage || globalThis.localStorage).getItem(key)); }
        catch { return null; }
    }
    function save(key, value) {
        try { (storage || globalThis.localStorage).setItem(prefix + key, JSON.stringify(value)); }
        catch { /* Private browsing may disable persistence. */ }
    }
    // Capture the original owner before login changes Vuex, but wait for the
    // first config to distinguish user choices from uninitialized defaults.
    const previous = read('vuex')?.settings;
    const owner = previous?.currentUserId;
    const firstVisit = previous?.defaultsSet === false;
    let legacy = read(prefix + 'guest') ? null : snapshot(previous);
    function importLegacy(serverDefaults) {
        if (!legacy) return;
        if (firstVisit) {
            for (const key of Object.keys(serverDefaults)) delete legacy[key];
        }
        if (has(legacy)) save('legacy', {owner, ui:legacy});
        save('guest', owner && owner !== 'default' ? {} : legacy);
        legacy = null;
    }
    let active, applying = false, guest = false, revision = 0, last = snapshot(store.state.settings);
    let defaults = snapshot(store.initialSettings);

    function status(error = false) {
        store.commit('setUiSync', {available:!!active, local:!!active?.local, error});
    }
    function persist(s) {
        save(s.key, {local:s.local, device:s.device, pending:s.pending, seed:s.seed});
    }
    function apply(value) {
        const patch = diff({...defaults, ...value}, snapshot(store.state.settings));
        if (!has(patch)) return;
        applying = true;
        try { store.commit('setSettings', patch); }
        finally { applying = false; }
    }
    function render(s) {
        apply(s.local ? s.device : {...s.seed, ...s.remote, ...s.pending});
    }
    function leave() {
        if (!active) return;
        clearTimeout(active.timer);
        active.controller.abort();
        active = null;
        revision++;
        status();
        apply(normalize(read(prefix + 'guest')));
    }

    async function flush() {
        const s = active;
        if (!s || s.local || store.state.settings.currentUserId !== s.id) return;
        if (s.busy) {
            // The writer handles failures and keeps the failed patch for a retry.
            await s.busy.catch(() => {});
            return;
        }
        clearTimeout(s.timer);
        const initialize = has(s.seed);
        if (!initialize && !has(s.pending)) return;
        const patch = {...(initialize ? s.seed : s.pending)};
        try {
            s.busy = send(s.id, patch, initialize, s.controller.signal);
            const result = await s.busy;
            if (s !== active) return;
            if (!result?.uiPreferences) throw new Error('Нет настроек профиля');
            s.remote = normalize(result.uiPreferences);
            if (initialize) s.seed = {};
            else for (const [key, value] of Object.entries(patch)) {
                if (s.pending[key] === value) delete s.pending[key];
            }
            revision++;
            persist(s);
            render(s);
            status();
        } catch {
            // Retry on a new edit, reconnect, visibility change or next login.
            if (s === active) status(true);
            return;
        } finally {
            s.busy = null;
        }
        if (has(s.pending)) await flush();
    }

    function receive(config, stamp) {
        const s = active;
        const profile = config?.currentUserProfile;
        if (!s || !config.profileAuthorized || profile?.id !== s.id || !profile.uiPreferences
            || stamp !== revision || s.busy) return;
        s.remote = normalize(profile.uiPreferences);
        if (has(s.remote) && has(s.seed)) {
            s.seed = {};
            persist(s);
        }
        render(s);
        if (has(s.seed) || has(s.pending)) flush();
    }

    function connect(config, stamp) {
        const profile = config.currentUserProfile;
        const supported = config.clientApi?.features?.includes('uiPreferences');
        const id = supported && config.profileAuthorized && !profile?.anonymousProfile && profile?.id;
        guest = supported && !config.profileAuthorized;
        const serverDefaults = snapshot(config.uiDefaults);
        defaults = {...snapshot(store.initialSettings), ...serverDefaults};
        if (active && active.id !== id) leave();
        if (!supported) return;
        importLegacy(serverDefaults);
        if (!id) {
            apply(normalize(read(prefix + 'guest')));
            return;
        }
        if (active) return receive(config, stamp);
        const key = 'user:' + id;
        const saved = read(prefix + key);
        const remote = normalize(profile.uiPreferences);
        const old = read(prefix + 'legacy');
        const migrate = !saved && old?.ui && (!old.owner || old.owner === 'default' || old.owner === id);
        const original = migrate ? normalize(old.ui) : {};
        const seed = has(remote) ? {} : migrate ? diff(original, defaults) : normalize(saved?.seed);
        active = {id, key, remote, seed, controller:new AbortController(), local:saved?.local === true,
            device:migrate && has(remote) ? original : normalize(saved?.device), pending:normalize(saved?.pending)};
        revision++;
        persist(active);
        if (migrate) save('legacy', {});
        render(active);
        status();
        flush();
    }

    function setLocal(local) {
        const s = active;
        if (!s || s.local === local) return;
        // A mode change ends the old writer. A late reply must not replace a
        // newer remote snapshot, even after switching back to this same profile.
        clearTimeout(s.timer);
        s.controller.abort();
        const device = local && !has(s.device) ? snapshot(store.state.settings) : s.device;
        active = {id:s.id, key:s.key, remote:s.remote, device, local,
            seed:{}, pending:{}, controller:new AbortController()};
        revision++;
        persist(active);
        render(active);
        status();
    }

    const unsubscribe = store.subscribe(({type}, state) => {
        if (type !== 'setSettings') return;
        const next = snapshot(state.settings);
        const changed = diff(next, last);
        last = next;
        const s = active;
        if (s && state.settings.currentUserId !== s.id) return leave();
        if (applying || !has(changed)) return;
        if (!s) {
            if (guest && !state.config.profileAuthorized) save('guest', next);
            return;
        }
        revision++;
        if (s.local) s.device = next;
        else {
            Object.assign(s.pending, changed);
            clearTimeout(s.timer);
            s.timer = setTimeout(flush, 150);
        }
        persist(s);
    });
    return {connect, receive, setLocal, flush, leave, snapshot:() => ++revision,
        dispose() {unsubscribe(); clearTimeout(active?.timer); active?.controller.abort();}};
}

module.exports = {createUiSync};
