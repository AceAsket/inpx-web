<template>
    <div>
        <q-dialog v-model="busyDialogVisible" no-route-dismiss no-esc-dismiss no-backdrop-dismiss>
            <div class="q-pa-lg bg-white column" style="width: 400px">
                <div style="font-weight: bold; font-size: 120%;">
                    {{ mainMessage }}
                </div>

                <div v-show="jobMessage" class="q-mt-sm" style="width: 350px; white-space: nowrap; overflow: hidden">
                    {{ jobMessage }}
                </div>
                <div v-show="jobMessage">
                    <q-linear-progress stripe rounded size="30px" :value="progress" color="green">
                        <div class="absolute-full flex flex-center">
                            <div class="text-black bg-white" style="font-size: 10px; padding: 1px 4px 1px 4px; border-radius: 4px">
                                {{ (progress*100).toFixed(2) }}%
                            </div>
                        </div>
                    </q-linear-progress>
                </div>
                <!--div class="q-ml-sm">
                    {{ jsonMessage }}
                </div-->                
            </div>
        </q-dialog>
    </div>
</template>

<script>
//-----------------------------------------------------------------------------
import vueComponent from '../vueComponent.js';

//import _ from 'lodash';

import wsc from './webSocketConnection';
import * as utils from '../../share/utils';
import * as cryptoUtils from '../../share/cryptoUtils';
import LockQueue from '../../../server/core/LockQueue';
import {watchReaderEvents} from './readerEvents';
import {createUiSync} from './uiSync';
import uiThemes from '../../../shared/UiThemes';

const webAppVersion = (typeof __INPX_WEB_VERSION__ !== 'undefined' ? __INPX_WEB_VERSION__ : '');

const rotor = '|/-\\';
const profileSessionStorageKey = 'inpx-web-profile-session';
const profileLoginHistoryStorageKey = 'inpx-web-profile-login-history';
const stepBound = [
    0,
    0,// jobStep = 1
    40,// jobStep = 2
    50,// jobStep = 3
    54,// jobStep = 4
    58,// jobStep = 5
    69,// jobStep = 6
    69,// jobStep = 7
    70,// jobStep = 8
    95,// jobStep = 9
    100,// jobStep = 10
];

const componentOptions = {
    components: {
    },
    watch: {
        settings() {
            this.loadSettings();
        },
        modelValue(newValue) {
            this.accessGranted = newValue;
        },
        accessGranted(newValue) {
            this.$emit('update:modelValue', newValue);
        }
    },
};
class Api {
    _options = componentOptions;
    _props = {
        modelValue: Boolean,
    };
    accessGranted = false;

    busyDialogVisible = false;
    mainMessage = '';
    jobMessage = '';
    //jsonMessage = '';
    progress = 0;
    accessToken = '';
    currentUserId = '';
    profileAccessToken = '';
    profileSigningOut = false;
    readerThemeSync = null;
    uiSync = null;
    readerBookRequests = new Set();
    profileLoginPromise = null;
    _configFetchPromise = null;
    indexWaitMessage = '';
    ratingIndexWait = null;

    created() {
        this.commit = this.$store.commit;
        this.lock = new LockQueue();
        this.uiSync = createUiSync(this.$store, (userId, preferences, initialize, signal) =>
            this.request({action:'update-ui-preferences', preferences, initialize}, 10,
                {userId, signal, suppressProfileLogin:true, suppressAccessLogin:true}));
        this.loadSettings();
    }

    mounted() {
        if (!this.isStandaloneReaderLab) {
            this.removeAccessObserver = wsc.observe({
                event: message => {
                    if (message.kind === 'access-policy')
                        this.updateConfig();
                },
            });
            this.updateConfig();//no await
        }
    }

    beforeUnmount() {
        this.removeAccessObserver?.();
        this.uiSync?.dispose();
    }

    async saveAdminAccess(access) {
        return this.request({action: 'update-admin-access', access}, 30);
    }

    async saveAdminRuntime(settings, debugLogging) {
        return this.request({action: 'update-admin-runtime', settings, debugLogging}, 30);
    }

    get isStandaloneReaderLab() {
        const route = (this.$router && this.$router.currentRoute && this.$router.currentRoute.value)
            ? this.$router.currentRoute.value
            : this.$route;
        return String((route && route.path) || '').startsWith('/reader-lab');
    }

    readStoredProfileSession() {
        try {
            const raw = localStorage.getItem(profileSessionStorageKey);
            if (!raw)
                return {};

            const parsed = JSON.parse(raw);
            const currentUserId = String(parsed.currentUserId || '').trim();
            if (parsed.profileAccessToken) {
                // Scrub any legacy bearer token previously written to localStorage;
                // browser sessions now rely on HttpOnly cookies.
                this.writeStoredProfileSession(currentUserId);
            }
            return {currentUserId};
        } catch (e) {
            return {};
        }
    }

    writeStoredProfileSession(currentUserId = '') {
        try {
            if (!currentUserId) {
                localStorage.removeItem(profileSessionStorageKey);
                return;
            }

            this.rememberStoredProfileLogin(currentUserId);
            localStorage.setItem(profileSessionStorageKey, JSON.stringify({
                currentUserId: String(currentUserId || '').trim(),
            }));
        } catch (e) {
            // ignore storage failures
        }
    }

    readStoredProfileLoginHistory() {
        try {
            const raw = localStorage.getItem(profileLoginHistoryStorageKey);
            const parsed = JSON.parse(raw || '[]');
            return Array.isArray(parsed)
                ? parsed.map(item => String(item || '').trim()).filter(Boolean)
                : [];
        } catch (e) {
            return [];
        }
    }

    rememberStoredProfileLogin(currentUserId = '') {
        try {
            const normalized = String(currentUserId || '').trim();
            if (!normalized)
                return;

            const history = this.readStoredProfileLoginHistory();
            if (!history.includes(normalized))
                history.push(normalized);
            localStorage.setItem(profileLoginHistoryStorageKey, JSON.stringify(history.slice(-20)));
        } catch (e) {
            // ignore storage failures
        }
    }

    hasStoredProfileLogin(currentUserId = '') {
        const normalized = String(currentUserId || '').trim();
        return !!(normalized && this.readStoredProfileLoginHistory().includes(normalized));
    }

    loadSettings() {
        const settings = this.settings;
        const storedProfile = this.readStoredProfileSession();

        if (storedProfile.currentUserId)
            this.rememberStoredProfileLogin(storedProfile.currentUserId);

        if (!settings.currentUserId && storedProfile.currentUserId)
            this.commit('setSettings', storedProfile);

        const resolvedSettings = this.$store.state.settings;
        this.accessToken = resolvedSettings.accessToken;
        this.currentUserId = resolvedSettings.currentUserId;
        this.profileAccessToken = resolvedSettings.profileAccessToken;
    }

    async updateConfig(options = {}) {
        if (this.profileSigningOut) return;
        let resolveConfigFetch = null;
        let ownConfigFetchPromise = null;
        if (!this._configFetchPromise) {
            ownConfigFetchPromise = new Promise(resolve => {
                resolveConfigFetch = resolve;
            });
            this._configFetchPromise = ownConfigFetchPromise;
        }
        const finishConfigFetch = () => {
            if (resolveConfigFetch) {
                const done = resolveConfigFetch;
                resolveConfigFetch = null;
                done();
            }
        };
        try {
            this.loadSettings();
            const sync = this.readerThemeSync;
            const stamp = sync?.snapshot();
            const uiStamp = this.uiSync?.snapshot();
            const owner = this.settings.currentUserId;
            let config = await this.getConfig();
            if (this.profileSigningOut || this.settings.currentUserId !== owner || sync !== this.readerThemeSync) return;
            const selectedUserId = String(this.settings.currentUserId || this.currentUserId || '').trim();
            if (!selectedUserId && !config.profileAuthorized && !config.profileLoginRequired && Array.isArray(config.userProfiles)) {
                const preferredProfile = config.userProfiles.find(profile => profile && !profile.anonymousProfile && !profile.isAdmin)
                    || config.userProfiles.find(profile => profile && !profile.anonymousProfile);
                if (preferredProfile && preferredProfile.id !== config.currentUserId) {
                    config = await this.getConfig(preferredProfile.id);
                    if (this.profileSigningOut || this.settings.currentUserId || this.currentUserId) return;
                }
            }
            const profile = config.currentUserProfile;
            if (sync && config.profileAuthorized && profile?.id === sync.userId && !profile.anonymousProfile) {
                if (!sync.accept(stamp, profile.readerPreferences?.followAppTheme === true)) {
                    profile.readerPreferences ||= {};
                    profile.readerPreferences.followAppTheme = sync.value;
                }
            }
            config.webAppVersion = webAppVersion;
            const loginWasRequired = this.$store.state.config.profileLoginRequired;
            this.commit('setConfig', config);
            finishConfigFetch();
            if (this.profileLoginPromise && loginWasRequired && !config.profileLoginRequired)
                this.$root.stdDialog.dismissRequiredProfileLogin();
            if (config.profileLoginRequired && !config.profileAuthorized) {
                this.uiSync?.leave();
                this.accessGranted = false;
                if (options.skipProfileLogin)
                    return;
                await this.showProfileLoginDialog('', {required: true});
                return;
            }
            if (config.profileAuthorized && config.currentUserId && this.settings.currentUserId !== config.currentUserId)
                this.commit('setSettings', {currentUserId: config.currentUserId});
            else if (!selectedUserId)
                this.commit('setSettings', {currentUserId: config.currentUserId || ''});
            if (config.profileAuthorized && this.$store.state.settings.currentUserId)
                this.writeStoredProfileSession(this.$store.state.settings.currentUserId, this.$store.state.settings.profileAccessToken || this.profileAccessToken);
            else if (!config.profileAuthorized) {
                const rememberedUserId = String(this.$store.state.settings.currentUserId || selectedUserId || '').trim();
                this.commit('setSettings', {
                    currentUserId: rememberedUserId,
                    profileAccessToken: '',
                });
                this.profileAccessToken = '';
                this.writeStoredProfileSession(rememberedUserId, '');
            }
            const defaults = config.uiDefaults;
            if (!this.settings.defaultsSet && defaults && typeof defaults === 'object' && !Array.isArray(defaults))
                this.commit('setSettings', {...defaults, defaultsSet:true});
            this.uiSync?.connect(config, uiStamp);
            // The router resolved a bare URL before the remote profile was available.
            if (!this.accessGranted && this.$route?.redirectedFrom?.fullPath === '/') {
                const settings = this.$store.state.settings;
                const path = uiThemes.resolveStartPath(settings.startPage, settings.lastSection);
                if (path !== this.$route.path) await this.$router.replace(path);
            }
            this.accessGranted = true;
        } catch (e) {
            if (this.profileSigningOut) return;
            if (options.throwOnError) throw e;
            this.$root.stdDialog.alert(e.message, 'Ошибка');
        } finally {
            finishConfigFetch();
            if (ownConfigFetchPromise && this._configFetchPromise === ownConfigFetchPromise && !this.$store.state.config?.clientApi)
                this._configFetchPromise = null;
        }
    }

    get settings() {
        return this.$store.state.settings;
    }

    async showPasswordDialog() {
        try {
            await this.lock.get();//заход только один раз, остальные ждут закрытия диалога
        } catch (e) {
            return;
        }

        try {
            const result = await this.$root.stdDialog.password('Введите пароль:', 'Доступ ограничен', {
                inputValidator: (str) => (str ? true : 'Пароль не должен быть пустым'),
                userName: 'access',
                noEscDismiss: true,
                noBackdropDismiss: true,
                noCancel: true,
            });

            if (result && result.value) {
                //получим свежую соль
                const response = await wsc.message(await wsc.send({}), 10);
                let salt = '';
                if (response && response.error == 'need_access_token' && response.salt)
                    salt = response.salt;

                const accessToken = utils.toHex(cryptoUtils.sha256(result.value + salt));
                this.commit('setSettings', {accessToken});
            }
        } finally {
            this.lock.errAll();
            this.lock.ret();
        }
    }

    async showBusyDialog() {
        try {
            await this.lock.get();//заход только один раз, остальные ждут закрытия диалога
        } catch (e) {
            return;
        }

        this.mainMessage = '';
        this.jobMessage = '';
        this.busyDialogVisible = true;
        try {
            let ri = 0;
            while (1) {// eslint-disable-line
                const params = {action: 'get-worker-state', workerId: 'server_state'};
                if (this.accessToken)
                    params.accessToken = this.accessToken;
                if (this.currentUserId)
                    params.userId = this.currentUserId;
                if (this.profileAccessToken)
                    params.profileAccessToken = this.profileAccessToken;

                const server = await wsc.message(await wsc.send(params));

                if (server.state != 'normal') {
                    this.mainMessage = `${server.serverMessage} ${rotor[ri]}`;
                    if (server.job == 'load inpx') {
                        this.jobMessage = `${server.jobMessage} (${server.recsLoaded}): ${server.fileName}`;
                    } else {
                        this.jobMessage = server.jobMessage;
                    }

                    //this.jsonMessage = server;

                    const jStep = server.jobStep;

                    if (jStep && stepBound[jStep] !== undefined) {
                        const sp = server.progress || 0;
                        const delta = stepBound[jStep + 1] - stepBound[jStep];
                        this.progress = (stepBound[jStep] + sp*delta)/100;
                    }
                } else {
                    break;
                }

                await utils.sleep(300);
                ri = (ri < rotor.length - 1 ? ri + 1 : 0);
            }
        } finally {
            this.busyDialogVisible = false;
            this.lock.errAll();
            this.lock.ret();
        }
    }

    async request(params, timeoutSecs = 10, options = {}) {
        let errCount = 0;
        let retriedSilentRead = false;
        let retryCount = 0;
        const maxRetries = 5;
        while (1) {// eslint-disable-line
            if(options.signal?.aborted)throw options.signal.reason || new Error('Запрос отменён');
            if (this.profileSigningOut && params.action !== 'logout-user-profile')
                throw new Error('Выполняется выход из профиля');
            try {
                const payload = {...params};
                const settings = this.settings;
                const accessToken = settings.accessToken || this.accessToken;
                const currentUserId = options.userId ?? (settings.currentUserId || this.currentUserId);
                const csrfToken = this.$store.state.config.csrfToken;

                if (accessToken)
                    payload.accessToken = accessToken;
                if (currentUserId)
                    payload.userId = currentUserId;
                const profileAccessToken = settings.profileAccessToken || this.profileAccessToken;
                if (profileAccessToken)
                    payload.profileAccessToken = profileAccessToken;
                if (csrfToken)
                    payload.csrfToken = csrfToken;

                const response = await wsc.message(await wsc.send(payload), timeoutSecs, options.onProgress);
                if(options.signal?.aborted)throw options.signal.reason || new Error('Запрос отменён');
                if (this.profileSigningOut && params.action !== 'logout-user-profile')
                    throw new Error('Выполняется выход из профиля');

                if (response && response.error == 'need_access_token') {
                    if (options.suppressAccessLogin) throw new Error('need_access_token');
                    this.accessGranted = false;
                    await this.showPasswordDialog();
                    if (params.action !== 'get-config')
                        await this.updateConfig();
                } else if (response && response.error == 'need_profile_login') {
                    if (this.$store.state.config.profileLoginRequired)
                        this.accessGranted = false;
                    if (options.suppressProfileLogin)
                        throw new Error('need_profile_login');
                    await this.showProfileLoginDialog('', {required: !!this.$store.state.config.profileLoginRequired});
                } else if (response && response.error == 'server_busy') {
                    if (++retryCount > maxRetries)
                        throw new Error('Сервер занят. Повторите запрос позже.');
                    await this.showBusyDialog();
                } else if (response && response.error == 'bad_csrf_token') {
                    if (++retryCount > maxRetries)
                        throw new Error('Не удалось обновить токен безопасности. Обновите страницу.');
                    await this.updateConfig({skipProfileLogin: !!this.profileLoginPromise});
                } else {
                    if (response.error) {
                        throw Object.assign(new Error(response.error), {code: response.errorCode});
                    }

                    return response;
                }

                errCount = 0;
            } catch(e) {
                if(options.signal?.aborted)throw options.signal.reason || new Error('Запрос отменён');
                // The socket timed out without receiving any frames. Only
                // replay known reads, never a change that might have succeeded.
                if (e.code === 'WS_SILENT' && !retriedSilentRead &&
                    ['get-book-preview', 'get-book-info', 'get-admin-dashboard', 'bookSearch'].includes(params.action)) {
                    retriedSilentRead = true;
                    continue;
                }
                errCount++;
                if (e.message !== 'WebSocket не отвечает' || errCount > 10) {
                    errCount = 0;
                    throw e;
                }
                await utils.sleep(100);
            }
        }
    }

    async catalogSuggest(options) {
        return this.request({action: 'catalog-suggest', options}, 30, {suppressProfileLogin: true});
    }

    async telegramBotAccount(operation, options = {}) {
        return this.request({action: 'telegram-bot-account', operation, options}, 30);
    }

    async notifications(operation = 'list', payload = {}, summary = false) {
        const action = operation === 'list' ? 'get-notifications' : 'change-notifications';
        return this.request({action, operation, payload, summary}, 30, {suppressProfileLogin:true});
    }

    async getLibraryFollows(options = {}, requestOptions = {}) {
        return this.request({action: 'get-library-follows', options}, 60, requestOptions);
    }

    async changeLibraryFollow(operation, payload, requestOptions = {}) {
        return this.request({action: 'change-library-follow', operation, payload}, 60, requestOptions);
    }

    async catalogBrowse(options) {
        return this.request({action: 'catalog-browse', options}, 30);
    }

    async catalogRandomBook(options = {}, requestOptions = {}) {
        return this.request({action: 'catalog-random-book', options}, 30, {suppressProfileLogin: true, ...requestOptions});
    }

    async catalogEntity(options, requestOptions = {}) {
        return this.request({action: 'catalog-entity', options}, 60, requestOptions);
    }

    async markSeriesUntil(options) {
        return this.request({action: 'mark-series-until', options}, 120);
    }

    async search(from, query, signal) {
        await this.waitForRatingIndex(query, signal);
        if (signal?.aborted) throw signal.reason;
        return await this.request({action: 'search', from, query}, 30);
    }

    async bookSearch(query, signal) {
        await this.waitForRatingIndex(query, signal);
        if (signal?.aborted) throw signal.reason;
        return await this.request({action: 'bookSearch', query}, 30);
    }

    async waitForRatingIndex(query, signal) {
        if (signal?.aborted) throw signal.reason;
        if (!String(query?.ratingCount || '').trim()) return;
        require('../../../shared/RatingCount').parse(query.ratingCount);
        let wait = this.ratingIndexWait;
        if (!wait) {
            // Promises remain unproxied in Vue; each consumer can leave the shared poll independently.
            wait = (async() => {
                try {
                    for (;;) {
                        const status = await this.request({action:'get-rating-index-status'},10);
                        if (!wait.users || status.state === 'ready') return;
                        if (status.state === 'error') throw new Error(status.error || 'Не удалось подготовить индекс голосов');
                        this.indexWaitMessage = `Индекс голосов готовится${status.total ? ` · ${status.done.toLocaleString()} из ${status.total.toLocaleString()}` : ''}. Поиск продолжится автоматически.`;
                        await new Promise(resolve => {
                            const timer = setTimeout(resolve,2000);
                            wait.wake = () => {clearTimeout(timer); resolve();};
                        });
                        if (!wait.users) return;
                    }
                } finally {
                    wait?.wake?.();
                    if (this.ratingIndexWait === wait) {this.indexWaitMessage = ''; this.ratingIndexWait = null;}
                }
            })();
            wait.users = 0;
            this.ratingIndexWait = wait;
        }
        wait.users++;
        return new Promise((resolve, reject) => {
            let settled = false;
            const finish = error => {
                if (settled) return;
                settled = true;
                signal?.removeEventListener('abort', abort);
                if (--wait.users === 0 && this.ratingIndexWait === wait) {
                    this.ratingIndexWait = null; this.indexWaitMessage = ''; wait.wake?.();
                }
                if (error) reject(error); else resolve();
            };
            const abort = () => finish(signal.reason || new Error('Поиск отменён'));
            signal?.addEventListener('abort', abort, {once:true});
            wait.then(() => finish(), finish);
        });
    }

    async getBackgroundTasks() {return this.request({action:'get-background-tasks'},15);}
    async libraryFollows(operation = 'list', payload = {}) {
        return this.request(operation === 'list' ? {action:'get-library-follows',options:payload} : {action:'change-library-follow',operation,payload},30);
    }
    async manageIsbnIndex(operation, options = {}) {return this.request({action:operation === 'cancel' ? 'cancel-isbn-index' : 'start-isbn-index',options},15);}
    async setIsbnThreads(workers) {return this.request({action:'set-admin-isbn-threads', workers},15);}
    async startLibraryAudit(options) {return this.request({action:'start-library-audit',options},15);}
    async cancelLibraryAudit() {return this.request({action:'cancel-library-audit'},15);}

    async getAuthorBookList(authorId, query = {}) {
        await this.waitForRatingIndex(query);
        return await this.request({action: 'get-author-book-list', authorId, query});
    }

    async getAuthorSeriesList(authorId, query = {}) {
        await this.waitForRatingIndex(query);
        return await this.request({action: 'get-author-series-list', authorId, query});
    }

    async getAuthorInfo(authorId, author) {
        return await this.request({action: 'get-author-info', authorId, author}, 120);
    }

    async getSeriesBookList(series, query = {}) {
        await this.waitForRatingIndex(query);
        return await this.request({action: 'get-series-book-list', series, query});
    }

    async getGenreTree() {
        return await this.request({action: 'get-genre-tree'});
    }

    async getDiscoveryShelves(options = {}, requestOptions = {}) {
        return await this.request(Object.assign({action: 'get-discovery-shelves'}, options || {}), 300, requestOptions);
    }

    async updateDiscoveryPreferences(preferences = {}) {
        return await this.request({action: 'update-discovery-preferences', preferences}, 120);
    }

    async recordDiscoveryEvents(events = []) {
        return await this.request({action: 'record-discovery-events', events}, 120);
    }

    async updateSharedDiscoveryConfig(discovery = {}) {
        return await this.request({action: 'update-shared-discovery-config', discovery}, 120);
    }

    async updateAdminIntegrations(integrations = {}) {
        return await this.request({action: 'update-admin-integrations', integrations}, 120);
    }

    async testAdminIntegration(kind) {
        return await this.request({action: 'test-admin-integration', kind}, 120);
    }

    async updateAdminOpds(opds = {}) {
        return await this.request({action: 'update-admin-opds', opds}, 120);
    }

    async getAdminDashboard() {
        return await this.request({action: 'get-admin-dashboard'}, 120);
    }

    async getAdminDashboardMetrics() {
        return await this.request({action: 'get-admin-dashboard-metrics'}, 120);
    }

    async getAdminPerformance() {
        return await this.request({action:'get-admin-performance'}, 30);
    }

    async setAdminResourceProfile(profile, limits) {
        return await this.request({action:'set-admin-resource-profile', profile, limits}, 30);
    }

    async startAdminBenchmark(options = {}) {
        return await this.request({action:'start-admin-benchmark', options}, 30);
    }

    async cancelAdminBenchmark() {
        return await this.request({action:'cancel-admin-benchmark'}, 30);
    }

    async getAdminEvents(options = {}) {
        return await this.request({action: 'get-admin-events', options}, 120);
    }

    async updateAdminEventLog(options = {}) {
        return await this.request({action: 'update-admin-event-log', options}, 120);
    }

    async addAdminTestEvent(level = 'warn') {
        return await this.request({action: 'add-admin-test-event', level}, 120);
    }

    async updateAdminLibrarySources(sources = []) {
        return await this.request({action: 'update-admin-library-sources', sources}, 120);
    }

    async adminDiagnoseLibrarySource(source) {
        return await this.request({action: 'admin-diagnose-library-source', source}, 300);
    }

    async updateAdminCache(cache = {}) {
        return await this.request({action: 'update-admin-cache', cache}, 120);
    }

    async adminCleanCache(kind = 'all') {
        return await this.request({action: 'admin-clean-cache', kind}, 300);
    }

    async adminCleanBrokenCovers() {
        return await this.request({action: 'admin-clean-broken-covers'}, 300);
    }

    async adminRebuildCover(bookUid) {
        return await this.request({action: 'admin-rebuild-cover', bookUid}, 300);
    }

    async adminReindex() {
        return await this.request({action: 'admin-reindex'}, 120);
    }

    async exportAdminSettings() {
        return await this.request({action: 'export-admin-settings'}, 120);
    }

    async importAdminSettings(data) {
        return await this.request({action: 'import-admin-settings', data}, 120);
    }

    async createAdminBackup() {
        return await this.request({action: 'create-admin-backup'}, 300);
    }

    async importAdminBackup(data) {
        return await this.request({action: 'import-admin-backup', data}, 300);
    }

    async previewAdminBackup(data) {
        return this.request({action: 'preview-admin-backup', data}, 300);
    }

    canUploadAdminBackupHttp() {
        const config = this.$store.state.config || {};
        return !!(config.clientApi?.features?.includes('adminBackupHttpUpload')
            && typeof FormData !== 'undefined'
            && typeof fetch === 'function');
    }

    async uploadAdminBackup(kind, {file, password = '', fingerprint = ''} = {}) {
        if (kind !== 'preview' && kind !== 'restore')
            throw new Error('Неизвестная операция резервной копии');
        if (!file)
            throw new Error('Выберите файл резервной копии');
        const config = this.$store.state.config || {};
        const settings = this.settings || {};
        const base = String(config.rootPathStatic || '').replace(/\/+$/, '');
        const headers = {};
        if (config.csrfToken)
            headers['x-inpx-csrf-token'] = config.csrfToken;
        const profileAccessToken = settings.profileAccessToken || this.profileAccessToken;
        if (profileAccessToken)
            headers['x-inpx-profile-token'] = profileAccessToken;
        const accessToken = settings.accessToken || this.accessToken;
        if (accessToken)
            headers['x-inpx-access-token'] = accessToken;

        const form = new FormData();
        if (password)
            form.append('password', String(password));
        if (kind === 'restore' && fingerprint)
            form.append('fingerprint', String(fingerprint));
        form.append('file', file, file.name || 'backup.zip');

        const response = await fetch(`${base}/admin-backups/${kind}`, {
            method: 'POST',
            credentials: 'same-origin',
            cache: 'no-store',
            redirect: 'error',
            headers,
            body: form,
        });
        const result = await response.json().catch(() => null);
        if (response.ok) {
            if (result && typeof result === 'object') {
                if (result.error)
                    throw new Error(result.error);
                return result;
            }
            throw new Error('Некорректный ответ сервера при обработке резервной копии');
        }
        const fallbackByStatus = {
            400: 'Некорректные данные резервной копии',
            401: 'Войдите в профиль администратора',
            403: 'Требуются права администратора и действующий токен CSRF',
            408: 'Истекло время загрузки бэкапа',
            409: 'Выполняется другая операция с резервными копиями',
            413: 'Превышен размер бэкапа',
            415: 'Ожидается multipart/form-data',
        };
        throw Object.assign(
            new Error(result?.error || fallbackByStatus[response.status] || `Не удалось обработать резервную копию (HTTP ${response.status})`),
            {status: response.status},
        );
    }

    async adminBackupVault(operation, options = {}) {
        return this.request({action: 'admin-backup-vault', operation, options}, 300);
    }

    async uploadAdminBook({file, sourceId = '', subfolder = '', autoReindex = true} = {}) {
        if (!file)
            throw new Error('Выберите файл книги');
        const config = this.$store.state.config || {};
        const settings = this.settings || {};
        const base = String(config.rootPathStatic || '').replace(/\/+$/, '');
        const headers = {};
        if (config.csrfToken)
            headers['x-inpx-csrf-token'] = config.csrfToken;
        const profileAccessToken = settings.profileAccessToken || this.profileAccessToken;
        if (profileAccessToken)
            headers['x-inpx-profile-token'] = profileAccessToken;
        const accessToken = settings.accessToken || this.accessToken;
        if (accessToken)
            headers['x-inpx-access-token'] = accessToken;

        const form = new FormData();
        if (sourceId)
            form.append('sourceId', String(sourceId));
        if (subfolder)
            form.append('subfolder', String(subfolder));
        form.append('autoReindex', autoReindex ? 'true' : 'false');
        form.append('file', file, file.name || 'book.fb2');

        const response = await fetch(`${base}/admin-upload`, {
            method: 'POST',
            credentials: 'same-origin',
            cache: 'no-store',
            redirect: 'error',
            headers,
            body: form,
        });
        const result = await response.json().catch(() => null);
        if (response.ok) {
            if (result && typeof result === 'object') {
                if (result.error)
                    throw new Error(result.error);
                return result;
            }
            throw new Error('Некорректный ответ сервера при загрузке книги');
        }
        const fallbackByStatus = {
            400: 'Некорректные данные загрузки книги',
            401: 'Войдите в профиль администратора',
            403: 'Требуются права администратора и действующий токен CSRF',
            408: 'Истекло время загрузки книги',
            409: 'Выполняется слишком много одновременных загрузок',
            413: 'Размер книги превышает лимит (64 МБ)',
            415: 'Ожидается multipart/form-data',
        };
        throw Object.assign(
            new Error(result?.error || fallbackByStatus[response.status] || `Не удалось загрузить книгу (HTTP ${response.status})`),
            {status: response.status},
        );
    }

    async listShareLinks(options = {}) {
        return await this.request({action: 'list-share-links', all: options.all === true}, 60);
    }

    async createShareLink({kind = 'book', targetId = '', title = '', ttlHours = 72, maxDownloads = 0} = {}) {
        return await this.request({action: 'create-share-link', kind, targetId, title, ttlHours, maxDownloads}, 60);
    }

    async revokeShareLink(linkId) {
        return await this.request({action: 'revoke-share-link', linkId}, 60);
    }

    async updateBookMetadata(bookUid, metadata = {}) {
        return await this.request({action: 'update-book-metadata', bookUid, metadata}, 120);
    }

    async getBookLink(bookUid) {
        return await this.request({action: 'get-book-link', bookUid}, 120);
    }

    async getBookCard(bookUid) {
        return await this.request({action: 'get-book-info', bookUid, card: true, lazyExtras:true}, 120);
    }

    async getBookPreview(bookUid, options = {}) {
        const {signal}=options;
        if(signal?.aborted)throw signal.reason || new Error('Запрос отменён');
        // The server's bounded shared read may finish for another consumer;
        // detach this view immediately without cancelling their operation.
        const pending=this.request({action:'get-book-preview',bookUid},30,{...options,suppressProfileLogin:true});
        if(!signal)return pending;
        return new Promise((resolve,reject)=>{
            const cleanup=()=>signal.removeEventListener('abort',abort);
            const abort=()=>{cleanup();reject(signal.reason || new Error('Запрос отменён'));};
            pending.then(value=>{cleanup();resolve(value);},error=>{cleanup();reject(error);});
            if(signal.aborted)abort();else signal.addEventListener('abort',abort,{once:true});
        });
    }

    async getBookReviews(bookUid, options = {}) {
        return this.request({action:'get-book-reviews', bookUid, wantProgress:typeof options.onProgress === 'function'},120,options);
    }

    async getBookGallery(bookUid) {
        return await this.request({action: 'get-book-gallery', bookUid}, 300);
    }

    usesReaderBookHttp() {
        const config = this.$store.state.config || {};
        return !!(config.clientApi?.features?.includes('readerBookHttp')
            && typeof fetch === 'function');
    }

    async getReaderBook(bookUid, options = {}) {
        if (options.signal?.aborted)
            throw options.signal.reason || new Error('Запрос отменён');
        if (!this.$store.state.config?.clientApi && this._configFetchPromise)
            await this._configFetchPromise;
        if (options.signal?.aborted)
            throw options.signal.reason || new Error('Запрос отменён');
        if (options.image && !this.usesReaderBookHttp())
            throw new Error('Иллюстрация недоступна');
        if (!this.usesReaderBookHttp())
            return await this.request({action: 'get-book-info', bookUid, readerOnly: true}, 300, options);

        const controller = new AbortController();
        const abort = () => controller.abort(options.signal.reason);
        options.signal?.addEventListener('abort', abort, {once: true});
        this.readerBookRequests.add(controller);
        try {
            return await this.requestReaderBookHttp(bookUid, {...options, signal: controller.signal});
        } finally {
            this.readerBookRequests.delete(controller);
            options.signal?.removeEventListener('abort', abort);
        }
    }

    waitForReaderImageRetry(delay, signal) {
        return new Promise((resolve, reject) => {
            const abort = () => {
                clearTimeout(timer);
                reject(signal.reason || new Error('Запрос отменён'));
            };
            const timer = setTimeout(() => {
                signal?.removeEventListener('abort', abort);
                resolve();
            }, delay);
            if (signal?.aborted) abort();
            else signal?.addEventListener('abort', abort, {once: true});
        });
    }

    // A paged reader keeps requesting ranges and pages until it is closed.
    // Stop its worker and all pending HTTP requests at logout, too.
    readerDocumentController() {
        const controller = new AbortController();
        if (this.profileSigningOut) {
            controller.abort(new Error('Выполняется выход из профиля'));
            return controller;
        }
        this.readerBookRequests.add(controller);
        controller.signal.addEventListener('abort', () => this.readerBookRequests.delete(controller), {once:true});
        return controller;
    }

    readerHttpSource(bookUid, userId) {
        const settings = this.settings || {};
        const headers = {};
        const accessToken = settings.accessToken || this.accessToken;
        if (accessToken)
            headers['x-inpx-access-token'] = accessToken;
        const profileAccessToken = settings.profileAccessToken || this.profileAccessToken;
        if (profileAccessToken)
            headers['x-inpx-profile-token'] = profileAccessToken;
        const currentUserId = String(userId ?? (settings.currentUserId || this.currentUserId) ?? '').trim();
        if (currentUserId && /^[ -~]+$/.test(currentUserId))
            headers['x-inpx-user-id'] = currentUserId;
        const base = String(this.$store.state.config?.rootPathStatic || '').replace(/\/+$/, '');
        return {url: base + '/reader-book?uid=' + encodeURIComponent(String(bookUid ?? '')), headers};
    }

    async requestReaderBookHttp(bookUid, options) {
        let retryCount = 0;
        const maxRetries = 5;
        for (;;) {
            if (options.signal?.aborted)
                throw options.signal.reason || new Error('Запрос отменён');
            if (this.profileSigningOut)
                throw new Error('Выполняется выход из профиля');

            const config = this.$store.state.config || {};
            let {url, headers} = this.readerHttpSource(bookUid, options.userId);
            if (options.image) {
                const {version, slot} = options.image;
                url += `&image=${slot}&version=${encodeURIComponent(version)}`;
            } else if (options.lazyImages && config.clientApi?.features?.includes('readerLazyImages')) {
                url += '&images=lazy';
            }
            const response = await fetch(url, {
                method: 'GET',
                credentials: 'same-origin',
                cache: 'no-store',
                redirect: 'error',
                headers,
                signal: options.signal,
            });
            if (options.signal?.aborted)
                throw options.signal.reason || new Error('Запрос отменён');
            if (this.profileSigningOut)
                throw new Error('Выполняется выход из профиля');

            if (options.image) {
                // Retry a busy image queue silently, never open a dialog for each illustration.
                if ((response.status === 503 || response.status === 429) && retryCount < 2) {
                    await response.body?.cancel();
                    await this.waitForReaderImageRetry(++retryCount * 250, options.signal);
                    continue;
                }
                if (!response.ok || !response.headers.get('content-type')?.startsWith('image/'))
                    throw new Error('Иллюстрация недоступна');
                return await response.blob();
            }
            const result = await response.json().catch(() => null);
            if (options.signal?.aborted)
                throw options.signal.reason || new Error('Запрос отменён');
            if (this.profileSigningOut)
                throw new Error('Выполняется выход из профиля');
            if (result?.error === 'need_access_token') {
                if (options.suppressAccessLogin)
                    throw new Error('need_access_token');
                this.accessGranted = false;
                await this.showPasswordDialog();
                await this.updateConfig();
                continue;
            }
            if (result?.error === 'need_profile_login') {
                if (this.$store.state.config.profileLoginRequired)
                    this.accessGranted = false;
                if (options.suppressProfileLogin)
                    throw new Error('need_profile_login');
                await this.showProfileLoginDialog('', {required: !!this.$store.state.config.profileLoginRequired});
                continue;
            }
            if (result?.error === 'server_busy') {
                if (++retryCount > maxRetries)
                    throw new Error('Сервер занят. Повторите запрос позже.');
                await this.showBusyDialog();
                continue;
            }
            if (response.status === 404 && !result?.error)
                return await this.request({action: 'get-book-info', bookUid, readerOnly: true}, 300, options);
            if (response.ok) {
                if (result && typeof result === 'object') {
                    if (result.error)
                        throw Object.assign(new Error(result.error), {code: result.errorCode});
                    return result;
                }
                throw new Error('Некорректный ответ сервера при загрузке книги.');
            }
            throw Object.assign(
                new Error(result?.error || `Не удалось загрузить книгу (HTTP ${response.status})`),
                {code: result?.errorCode, status: response.status},
            );
        }
    }

    async getReaderState(bookUid, options = {}) {
        const sync = this.readerThemeSync;
        const stamp = sync?.snapshot();
        const result = await this.request({action: 'get-reader-state', bookUid}, 120, options);
        if (sync && sync === this.readerThemeSync && (!options.userId || options.userId === sync.userId))
            sync.accept(stamp, result?.preferences?.followAppTheme);
        return result;
    }

    async getUserReadingLibrary(options = {}, requestOptions = {}) {
        return await this.request({action: 'get-user-reading-library', options}, 120, requestOptions);
    }

    async getMobileHome(limit = 100, requestOptions = {}) {
        return await this.request({action: 'get-mobile-home', limit}, 120, requestOptions);
    }

    watchReaderEvents(refresh, expired) {
        return watchReaderEvents(wsc, signal => this.request({action:'subscribe-client-events'}, 10,
            {signal,suppressProfileLogin:true,suppressAccessLogin:true}), refresh, expired);
    }

    async updateReaderProgress(bookUid, progress = {}, options = {}) {
        return await this.request({action: 'update-reader-progress', bookUid, progress}, 120, options);
    }

    setReadingHistoryHidden(book, hidden, generation, userId) {
        return this.updateReaderProgress(book.bookUid, {hidden, generation, baseRevision:book.revision},
            {userId, suppressProfileLogin:true});
    }

    async relinkReaderBook(bookUid, replacementBookUid, baseRevision) {
        return await this.request({action: 'relink-reader-book', bookUid, replacementBookUid, baseRevision}, 120);
    }

    async searchReaderReplacement(title, author, ext = '') {
        const payload = {action: 'search-reader-replacement', title, author};
        if (ext) payload.ext = ext;
        return await this.request(payload, 30);
    }

    async deleteReaderProgress(bookUid) {
        return await this.request({action: 'delete-reader-progress', bookUid}, 120);
    }

    forgetHiddenBook(book, generation, userId) {
        return this.request({action:'forget-hidden-book', bookUid:book.bookUid, revision:book.revision, generation}, 120,
            {userId, suppressProfileLogin:true});
    }

    async audioPosition(bookUid, variant, progress = null) {
        return await this.request({action: progress ? 'update-audio-position' : 'get-audio-position', bookUid, variant, progress}, 30);
    }

    async downloadBatch(selection, onProgress) {
        const result = await this.request({action: 'prepare-batch-download', selection, wantProgress:!!onProgress}, 600, {onProgress});
        const link = document.createElement('a');
        link.href = result.url; link.download = selection.inpx ? 'shelf.inpx.zip' : 'books.zip'; document.body.appendChild(link); link.click(); link.remove();
        return result;
    }

    async clearReaderProgress() {
        return await this.request({action: 'clear-reader-progress'}, 120);
    }

    async updateReaderPreferences(preferences = {}, options = {}) {
        const userId = options.userId ?? (this.settings.currentUserId || this.currentUserId);
        const sync = this.readerThemeSync;
        if (!sync || sync.userId !== userId) return;
        return sync.save(preferences, signal => this.request({action: 'update-reader-preferences', preferences},
            120, {...options, userId, signal}));
    }

    async addReaderBookmark(bookUid, bookmark = {}) {
        return await this.request({action: 'add-reader-bookmark', bookUid, bookmark}, 120);
    }

    async updateReaderBookmark(bookUid, bookmarkId, bookmark = {}) {
        return await this.request({action: 'update-reader-bookmark', bookUid, bookmarkId, bookmark}, 120);
    }

    async deleteReaderBookmark(bookUid, bookmarkId) {
        return await this.request({action: 'delete-reader-bookmark', bookUid, bookmarkId}, 120);
    }

    async getReadingLists(bookUid = '', requestOptions = {}) {
        return await this.request({action: 'get-reading-lists', bookUid}, 120, requestOptions);
    }

    async getOverviewPinnedShelves() {
        return this.request({action: 'get-overview-pinned-shelves'}, 120, {suppressProfileLogin: true});
    }

    async setOverviewPinnedShelves(shelfIds) {
        return this.request({action: 'set-overview-pinned-shelves', shelfIds}, 30, {suppressProfileLogin: true});
    }

    async getUserProfiles() {
        return await this.request({action: 'get-user-profiles'}, 120);
    }

    async loginUserProfile(login, password, otp, rememberDevice = false) {
        const config = this.$store.state.config;
        if (config.canRememberProfileDevice) {
            const base = String(config.rootPathStatic || '').replace(/\/+$/, '');
            const response = await fetch(`${base}/api/profile/login`, {
                method: 'POST', credentials: 'same-origin', cache: 'no-store', redirect: 'error',
                headers: {'Content-Type': 'application/json'},
                body: JSON.stringify({login, password, otp, rememberDevice, csrfToken: config.csrfToken,
                    accessToken: this.settings.accessToken || this.accessToken}),
            });
            const result = await response.json().catch(() => null);
            if (response.ok && result?.profileAccessToken) return result;
            if (!['bad_csrf_token', 'need_access_token', 'profile_web_login_unavailable'].includes(result?.code))
                throw Object.assign(new Error(result?.error || 'Не удалось войти в профиль'), {code: result?.code});
        }
        return this.request({action: 'login-user-profile', login, password, otp}, 120, {suppressProfileLogin:true});
    }

    async enrollRequiredProfileTotp(login, password, dialogOpts) {
        const enroll = (operation, payload) => this.request({action: 'profile-totp-enrollment', operation,
            payload: {login, password, ...payload}}, 30, {suppressProfileLogin: true});
        const setup = await enroll('start');
        let qr = '';
        try {
            const module = await import('qrcode');
            qr = await (module.default || module).toDataURL(setup.otpAuthUri, {width: 160, margin: 4});
        } catch { /* The setup key can be entered manually. */ }
        let error = '';
        for (;;) {
            const answer = await this.$root.stdDialog.profileOtp(
                'Администратор требует OTP для этого профиля. Отсканируйте QR-код или введите ключ вручную в приложении-аутентификаторе.',
                {...dialogOpts, setup: {secret: setup.secret, qr}, okLabel: 'Включить OTP', error});
            if (!answer) return null;
            try {
                const result = await enroll('enable', {enrollmentId: setup.enrollmentId, code: answer.code});
                await this.$root.stdDialog.profileOtpRecovery(result.recoveryCodes, dialogOpts);
                return result;
            } catch (failure) {
                if (failure.code !== 'INPX_INVALID_PROFILE_CREDENTIALS') throw failure;
                error = 'Не удалось подтвердить код. Проверьте код из приложения.';
            }
        }
    }

    async promptProfileOtp(login, password, dialogOpts) {
        const {canRememberProfileDevice, trustedBrowserDays} = this.$store.state.config;
        let error = '', rememberDevice = false;
        for (;;) {
            const answer = await this.$root.stdDialog.profileOtp('Введите текущий код из приложения-аутентификатора или резервный код.', {
                ...dialogOpts, noEscDismiss: true, noBackdropDismiss: true,
                trustedBrowserDays: canRememberProfileDevice ? trustedBrowserDays : 0, rememberDevice, error,
            });
            if (!answer) return null;
            rememberDevice = answer.rememberDevice;
            try {
                return await this.loginUserProfile(login, password, answer.code, rememberDevice);
            } catch (failure) {
                if (failure.code !== 'INPX_INVALID_PROFILE_CREDENTIALS') throw failure;
                error = 'Код не принят. Введите новый код из приложения или неиспользованный резервный код.';
            }
        }
    }

    async profileTotp(operation, payload) {
        return this.request({action: 'profile-totp', operation, payload}, 30, {suppressProfileLogin: true});
    }

    async resetUserProfileTotp(targetUserId, password, otp) {
        return this.request({action: 'reset-user-profile-totp', targetUserId, password, otp}, 30, {suppressProfileLogin: true});
    }

    async setUserProfileTotpRequired(targetUserId, required, password, otp) {
        return this.request({action: 'set-user-profile-totp-required', targetUserId, required, password, otp}, 30, {suppressProfileLogin: true});
    }

    async setProfileAuthPolicy(policy, password, otp) {
        return this.request({action: 'set-profile-auth-policy', ...policy, password, otp}, 30, {suppressProfileLogin: true});
    }

    async logoutUserProfile() {
        if (!this.profileSigningOut) await this.uiSync?.flush();
        return await this.request({action: 'logout-user-profile'}, 120);
    }

    async signOutProfile() {
        if (this.$store.state.config.profileBoundId)
            throw new Error('Профиль выбран через SSO. Для выхода завершите сеанс SSO.');
        await this.uiSync?.flush();
        this.profileSigningOut = true;
        for (const controller of this.readerBookRequests)
            controller.abort(new Error('Выполняется выход из профиля'));
        try { await this.logoutUserProfile(); }
        catch (error) { this.profileSigningOut = false; throw error; }
        this.uiSync?.leave();
        // Clear the stored credentials before settings watchers can restore them.
        this.writeStoredProfileSession('', '');
        this.currentUserId = 'default';
        this.profileAccessToken = '';
        this.commit('setSettings', {currentUserId: 'default', profileAccessToken: ''});
        this.commit('setConfig', {...this.$store.state.config,
            profileAuthorized: false, currentUserId: 'default', currentUserProfile: null, userProfiles: []});
        if (this.$store.state.config.profileLoginRequired)
            this.accessGranted = false;
    }

    async createUserProfile(profile) {
        return await this.request({action: 'create-user-profile', profile}, 120);
    }

    async updateUserProfile(targetUserId, profile) {
        return await this.request({action: 'update-user-profile', targetUserId, profile}, 120);
    }

    async koSyncSettings(operation = 'status', password) {
        return await this.request({action: 'kosync-settings', operation, password}, 120);
    }

    async deleteUserProfile(targetUserId) {
        return await this.request({action: 'delete-user-profile', targetUserId}, 120);
    }

    async setUserProfileBlocked(targetUserId, blocked) {
        return this.request({action: 'set-user-profile-blocked', targetUserId, blocked}, 30, {suppressProfileLogin:true});
    }

    async setUserGenreFilter(targetUserId, genreFilter) {
        return await this.request({action: 'set-user-genre-filter', targetUserId, genreFilter}, 120);
    }

    async saveGenreFilterPreset(preset) {
        return await this.request({action: 'save-genre-filter-preset', preset}, 120);
    }

    async deleteGenreFilterPreset(presetId) {
        return await this.request({action: 'delete-genre-filter-preset', presetId}, 120);
    }

    async getReadingList(listId, requestOptions = {}) {
        return await this.request({action: 'get-reading-list', listId}, 120, requestOptions);
    }

    async createReadingList(name) {
        return await this.request({action: 'create-reading-list', name}, 120);
    }

    async createReadingListWithVisibility(name, visibility = 'private', filters = null) {
        return await this.request({action: 'create-reading-list', name, visibility, filters}, 120);
    }

    async renameReadingList(listId, name) {
        return await this.request({action: 'rename-reading-list', listId, name}, 120);
    }

    async setReadingListVisibility(listId, visibility, opds) {
        return await this.request({action: 'set-reading-list-visibility', listId, visibility, opds}, 120);
    }

    async deleteReadingList(listId) {
        return await this.request({action: 'delete-reading-list', listId}, 120);
    }

    async exportReadingLists() {
        return await this.request({action: 'export-reading-lists'}, 120);
    }

    async importReadingLists(data) {
        return await this.request({action: 'import-reading-lists', data}, 120);
    }

    async updateReadingListBook(listId, bookUid, enabled) {
        return await this.request({action: 'update-reading-list-book', listId, bookUid, enabled}, 120);
    }

    async setReadingListBookRead(listId, bookUid, read) {
        return await this.request({action: 'set-reading-list-book-read', listId, bookUid, read}, 120);
    }

    async markReaderBooksRead(bookUids = [], read = true, options = {}) {
        return await this.request({action: 'mark-reader-books-read', bookUids, read, options}, 120);
    }

    async markSeriesRead(series, read = true) {
        return await this.request({action: 'mark-series-read', series, read}, 120);
    }

    async addSeriesToReadingList(listId, series) {
        return await this.request({action: 'add-series-to-reading-list', listId, series}, 120);
    }

    async activity(operation, data = {}) {
        return await this.request({action:'library-activity', operation, ...data}, 120);
    }

    async sendBookTelegram(bookUid, format = '') {
        const timeout = this.$store.state.config?.telegramUploadTimeoutSeconds || 300;
        return await this.request({action: 'send-book-telegram', bookUid, format}, timeout);
    }

    async sendBookEmail(bookUid, format = '') {
        return await this.request({action: 'send-book-email', bookUid, format}, 300);
    }

    async prepareReaderAudio(bookUid, speaker, mode, chapterIndex, options, consumerId) {
        return await this.request({action: 'prepare-reader-audio', bookUid, speaker, mode, chapterIndex, options, consumerId}, 120);
    }

    async getReaderAudioPlan(bookUid, mode, anchor = null) {
        return await this.request({action: 'get-reader-audio-plan', bookUid, mode, anchor}, 120);
    }

    async previewReaderVoice(speaker, options, sampleText, consumerId) {
        return await this.request({action: 'preview-reader-voice', speaker, options, sampleText, consumerId}, 120);
    }

    async cancelReaderAudio(consumerId) {
        if (this.$store.state.config?.clientApi?.features?.includes('cancelAudio'))
            return await this.request({action: 'cancel-reader-audio', consumerId}, 10, {suppressProfileLogin:true});
    }

    async getReaderAudioStatus(jobId) {
        return await this.request({action: 'get-reader-audio-status', jobId}, 30);
    }

    async getConfig(userId, options = {}) {
        return await this.request({action: 'get-config'}, 10, {...options, userId});
    }

    async logout() {
        if (this.$store.state.config.profileAuthorized) {
            try {
                await this.logoutUserProfile();
            } catch (e) {
                // Ignore profile session cleanup errors during global logout.
            }
        }
        await this.request({action: 'logout'});
        this.accessToken = '';
        this.currentUserId = '';
        this.profileAccessToken = '';
        this.commit('setSettings', {
            accessToken: '',
            currentUserId: '',
            profileAccessToken: '',
        });
        this.writeStoredProfileSession('', '');
        this.accessGranted = false;
        await this.updateConfig();
    }

    showProfileLoginDialog(prefillLogin = '', opts = {}) {
        if (!this.profileLoginPromise) {
            // Release the dialog before account controls for the new profile become visible.
            this.profileLoginPromise = this.promptProfileLogin(prefillLogin, opts).finally(() => {
                this.profileLoginPromise = null;
            }).then(result => result && this.applyProfileLogin(result));
        }
        return this.profileLoginPromise;
    }

    async promptProfileLogin(prefillLogin, opts) {
        const config = this.$store.state.config || {};
        const selectedUserId = String(this.settings.currentUserId || this.currentUserId || '').trim();
        const selectedProfile = Array.isArray(config.userProfiles)
            ? config.userProfiles.find((profile) => profile && profile.id === selectedUserId)
            : null;
        const current = selectedProfile || config.currentUserProfile || {};
        const dialogOpts = {
            dialogClass: opts.dialogClass || '',
            dialogStyle: opts.dialogStyle || null,
        };
        let result;
        let login = prefillLogin || current.login || '';
        while (!result) {
            const loginPrompt = await this.$root.stdDialog.profileLogin(
                'Введите логин и пароль профиля:',
                'Вход в профиль',
                Object.assign({}, dialogOpts, {
                    login,
                    noCancel: opts.required === true,
                    noEscDismiss: opts.required === true,
                    noBackdropDismiss: opts.required === true,
                }),
            );
            if (!loginPrompt && opts.required && !this.$store.state.config.profileLoginRequired)
                return null;
            if (!loginPrompt)
                throw new Error('Вход в профиль отменён');
            login = String(loginPrompt.login || '').trim();
            try {
                const password = String(loginPrompt.password || '');
                result = await this.loginUserProfile(login, password).catch(async error => {
                    if (error.code === 'need_profile_otp_setup')
                        return this.enrollRequiredProfileTotp(login, password, {...dialogOpts, noEscDismiss: true, noBackdropDismiss: true});
                    if (error.code !== 'need_profile_otp' && error.message !== 'need_profile_otp') throw error;
                    return this.promptProfileOtp(login, password, dialogOpts);
                });
                if (!result && !opts.required) throw new Error('Вход в профиль отменён');
            } catch (error) {
                if (!opts.required)
                    throw error;
                await this.$root.stdDialog.alert(error.message, 'Ошибка входа');
            }
        }
        return result;
    }

    async applyProfileLogin(result) {
        this.commit('setSettings', {
            currentUserId: result.userId,
            profileAccessToken: result.profileAccessToken || '',
        });
        this.currentUserId = result.userId;
        this.profileAccessToken = result.profileAccessToken || '';
        this.rememberStoredProfileLogin(result.userId);
        this.writeStoredProfileSession(result.userId, result.profileAccessToken || '');
        await this.updateConfig({skipProfileLogin:true});
        return result;
    }
}

export default vueComponent(Api);
//-----------------------------------------------------------------------------
</script>

<style scoped>
</style>
